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
    directory: TempDir,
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
        directory,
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

#[tokio::test]
async fn person_update_archive_and_restore_use_revisions_and_audit() {
    let harness = harness().await;
    let actor = Actor::user();
    let person = harness
        .application
        .create_person(
            NewPerson::simple("Personne À Modifier").expect("command"),
            &actor,
        )
        .await
        .expect("create person");

    let updated = harness
        .application
        .update_person(
            genea_application::UpdatePerson {
                id: person.id.clone(),
                expected_revision: person.revision,
                changes: NewPerson::simple("Personne Corrigée")
                    .expect("command")
                    .with_notes(Some("Correction test".to_owned())),
            },
            &actor,
        )
        .await
        .expect("update person");
    assert_eq!(updated.revision, person.revision + 1);
    assert_eq!(updated.display_name(), "Personne Corrigée");
    assert_eq!(updated.notes.as_deref(), Some("Correction test"));

    let stale = harness
        .application
        .update_person(
            genea_application::UpdatePerson {
                id: person.id.clone(),
                expected_revision: person.revision,
                changes: NewPerson::simple("Écrasement").expect("command"),
            },
            &actor,
        )
        .await;
    assert!(matches!(
        stale,
        Err(genea_application::ApplicationError::Conflict(_))
    ));

    harness
        .application
        .delete_person(
            genea_application::DeletePerson {
                id: person.id.clone(),
                expected_revision: updated.revision,
            },
            &actor,
        )
        .await
        .expect("archive unreferenced person");
    assert!(
        harness
            .application
            .get_person(&person.id)
            .await
            .expect("get person")
            .is_none()
    );
    let stored = harness
        .store
        .get_person(&person.id)
        .await
        .expect("raw get")
        .expect("archived row remains");
    assert!(stored.archived_at.is_some());

    let trash = harness
        .application
        .list_archived(PageRequest::first(20))
        .await
        .expect("trash");
    let entry = trash
        .items
        .iter()
        .find(|entry| entry.kind == EntityKind::Person && entry.id == person.id.to_string())
        .expect("person in trash");
    harness
        .application
        .restore_entity(
            genea_application::RestoreEntity {
                kind: EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: entry.revision,
            },
            &actor,
        )
        .await
        .expect("restore person");
    let restored = harness
        .application
        .require_person(&person.id)
        .await
        .expect("restored active person");
    assert!(restored.archived_at.is_none());
    assert_eq!(restored.revision, entry.revision + 1);

    let audit = harness
        .store
        .recent_audit(20)
        .await
        .expect("audit")
        .into_iter()
        .map(|entry| entry.action)
        .collect::<Vec<_>>();
    assert!(audit.contains(&"person.update".to_owned()));
    assert!(audit.contains(&"person.archive".to_owned()));
    assert!(audit.contains(&"person.restore".to_owned()));
}

#[tokio::test]
async fn archiving_a_referenced_person_hides_dependencies_without_losing_export() {
    let harness = harness().await;
    let demo = seed_demo(&harness.application).await.expect("seed demo");
    let person = harness
        .application
        .require_person(&demo.root)
        .await
        .expect("person");
    let before = harness.application.stats().await.expect("stats");
    let (active_gedcom, _) = harness
        .application
        .export_gedcom()
        .await
        .expect("active GEDCOM before archive");
    assert!(active_gedcom.contains("1 NAME Aurélie Verdier"));
    let active_search = harness
        .application
        .search(
            "1961-02-18",
            vec![EntityKind::Event],
            PageRequest::first(10),
        )
        .await
        .expect("active event search");
    assert_eq!(active_search.total, 1);

    harness
        .application
        .delete_person(
            genea_application::DeletePerson {
                id: demo.root.clone(),
                expected_revision: person.revision,
            },
            &Actor::user(),
        )
        .await
        .expect("archive referenced person");

    assert!(
        harness
            .application
            .get_person(&demo.root)
            .await
            .expect("get person")
            .is_none()
    );
    let events = harness
        .store
        .events_for_person(&demo.root, PageRequest::first(10))
        .await
        .expect("events");
    let relationships = harness
        .store
        .relationships_for_person(&demo.root, PageRequest::first(10))
        .await
        .expect("relationships");
    assert_eq!(events.total, 0, "events of an archived person are hidden");
    assert_eq!(
        relationships.total, 0,
        "relationships of an archived person are hidden"
    );
    let after = harness.application.stats().await.expect("stats");
    assert_eq!(after.people, before.people - 1);
    assert!(
        after.events < before.events,
        "workspace stats must exclude events hidden by the archived participant"
    );
    assert!(
        after.relationships < before.relationships,
        "workspace stats must exclude relationships hidden by the archived participant"
    );

    // A portable export is a backup: it must include the archived person and
    // the dependent rows hidden from the active workspace, or restore/migration
    // would silently lose genealogical data.
    let export = harness
        .application
        .export_with_media(true)
        .await
        .expect("export");
    assert!(export.people.iter().any(|person| person.id == demo.root));
    assert_eq!(export.events.len() as u64, before.events);
    assert_eq!(export.relationships.len() as u64, before.relationships);

    // GEDCOM is an interoperable rendering of the active workspace, not a
    // backup format: archived people and rows hidden through them must not
    // reappear there.
    let (gedcom, _) = harness
        .application
        .export_gedcom()
        .await
        .expect("active GEDCOM");
    assert!(!gedcom.contains("1 NAME Aurélie Verdier"));
    let hidden_search = harness
        .application
        .search(
            "1961-02-18",
            vec![EntityKind::Event],
            PageRequest::first(10),
        )
        .await
        .expect("hidden event search");
    assert_eq!(
        hidden_search.total, 0,
        "search must not expose an event hidden by an archived participant"
    );

    let portable = serde_json::to_string(&export).expect("serialize export");
    let restored_harness = crate::harness().await;
    restored_harness
        .application
        .import_json(&portable, false)
        .await
        .expect("import archived snapshot");
    let imported_trash = restored_harness
        .application
        .list_archived(PageRequest::first(20))
        .await
        .expect("imported trash");
    assert!(
        imported_trash
            .items
            .iter()
            .any(|entry| entry.kind == EntityKind::Person && entry.id == demo.root.to_string())
    );
    assert!(
        restored_harness
            .application
            .get_person(&demo.root)
            .await
            .expect("imported active lookup")
            .is_none()
    );

    let trash = harness
        .application
        .list_archived(PageRequest::first(20))
        .await
        .expect("trash");
    let entry = trash
        .items
        .iter()
        .find(|entry| entry.kind == EntityKind::Person && entry.id == demo.root.to_string())
        .expect("person in trash");
    harness
        .application
        .restore_entity(
            genea_application::RestoreEntity {
                kind: EntityKind::Person,
                id: demo.root.to_string(),
                expected_revision: entry.revision,
            },
            &Actor::user(),
        )
        .await
        .expect("restore referenced person");
    assert!(
        harness
            .application
            .get_person(&demo.root)
            .await
            .expect("get restored person")
            .is_some()
    );
}

#[tokio::test]
async fn all_entity_kinds_can_be_updated_with_optimistic_revisions() {
    let harness = harness().await;
    let actor = Actor::user();
    seed_demo(&harness.application).await.expect("seed demo");
    let export = harness.application.export().await.expect("export");

    let event = export.events.first().expect("event").clone();
    let updated_event = harness
        .application
        .update_event(
            genea_application::UpdateEvent {
                id: event.id.clone(),
                expected_revision: event.revision,
                changes: genea_application::NewEvent {
                    kind: event.kind.clone(),
                    date: event.date.clone(),
                    place: event.place.clone(),
                    participants: event.participants.clone(),
                    description: Some("description corrigée".to_owned()),
                },
            },
            &actor,
        )
        .await
        .expect("update event");
    assert_eq!(updated_event.revision, event.revision + 1);
    assert_eq!(
        updated_event.description.as_deref(),
        Some("description corrigée")
    );

    let relationship = export.relationships.first().expect("relationship").clone();
    let updated_relationship = harness
        .application
        .update_relationship(
            genea_application::UpdateRelationship {
                id: relationship.id.clone(),
                expected_revision: relationship.revision,
                changes: genea_application::NewRelationship {
                    kind: relationship.kind.clone(),
                    participants: relationship.participants.clone(),
                    start_date: relationship.start_date.clone(),
                    end_date: relationship.end_date.clone(),
                    notes: Some("relation corrigée".to_owned()),
                },
            },
            &actor,
        )
        .await
        .expect("update relationship");
    assert_eq!(updated_relationship.revision, relationship.revision + 1);
    assert_eq!(
        updated_relationship.notes.as_deref(),
        Some("relation corrigée")
    );

    let source = export.sources.first().expect("source").clone();
    let updated_source = harness
        .application
        .update_source(
            genea_application::UpdateSource {
                id: source.id.clone(),
                expected_revision: source.revision,
                changes: genea_application::NewSource {
                    kind: source.kind.clone(),
                    title: format!("{} — corrigée", source.title),
                    archive_reference: source.archive_reference.clone(),
                    repository: source.repository.clone(),
                    description: source.description.clone(),
                    url: source.url.clone(),
                    consultation_notes: Some("consultation vérifiée".to_owned()),
                },
            },
            &actor,
        )
        .await
        .expect("update source");
    assert_eq!(updated_source.revision, source.revision + 1);
    assert!(updated_source.title.ends_with("corrigée"));

    let assertion = export.assertions.first().expect("assertion").clone();
    let updated_assertion = harness
        .application
        .update_assertion(
            genea_application::UpdateAssertion {
                id: assertion.id.clone(),
                expected_revision: assertion.revision,
                changes: genea_application::NewAssertion {
                    subject: assertion.subject.clone(),
                    proposition: format!("{} (précisée)", assertion.proposition),
                    status: assertion.status,
                    source_ids: assertion.source_ids.clone(),
                    author: assertion.author.clone(),
                    confidence: Some(80),
                },
            },
            &actor,
        )
        .await
        .expect("update assertion");
    assert_eq!(updated_assertion.revision, assertion.revision + 1);
    assert_eq!(updated_assertion.confidence, Some(80));

    let media = export.media.first().expect("media").media.clone();
    let updated_media = harness
        .application
        .update_media(
            genea_application::UpdateMedia {
                id: media.id.clone(),
                expected_revision: media.revision,
                changes: genea_application::MediaMetadataChange {
                    kind: media.kind.clone(),
                    file_name: media.file_name.clone(),
                    caption: Some("légende corrigée".to_owned()),
                },
            },
            &actor,
        )
        .await
        .expect("update media");
    assert_eq!(updated_media.revision, media.revision + 1);
    assert_eq!(updated_media.caption.as_deref(), Some("légende corrigée"));
    assert_eq!(updated_media.content_hash, media.content_hash);

    let stale = harness
        .application
        .update_media(
            genea_application::UpdateMedia {
                id: media.id.clone(),
                expected_revision: media.revision,
                changes: genea_application::MediaMetadataChange {
                    kind: media.kind.clone(),
                    file_name: "ecrasement.jpg".to_owned(),
                    caption: None,
                },
            },
            &actor,
        )
        .await;
    assert!(matches!(
        stale,
        Err(genea_application::ApplicationError::Conflict(_))
    ));
}

#[tokio::test]
async fn purge_requires_archive_confirmation_revision_and_no_dependencies() {
    let harness = harness().await;
    let actor = Actor::user();
    let person = harness
        .application
        .create_person(
            NewPerson::simple("Personne À Purger").expect("command"),
            &actor,
        )
        .await
        .expect("create person");
    harness
        .application
        .delete_person(
            genea_application::DeletePerson {
                id: person.id.clone(),
                expected_revision: person.revision,
            },
            &actor,
        )
        .await
        .expect("archive person");
    let archived = harness
        .store
        .get_person(&person.id)
        .await
        .expect("raw get")
        .expect("archived row");

    let without_confirmation = harness
        .application
        .purge_entity(
            genea_application::PurgeEntity {
                kind: EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: archived.revision,
                confirmation: "oui".to_owned(),
            },
            &actor,
        )
        .await;
    assert!(matches!(
        without_confirmation,
        Err(genea_application::ApplicationError::InvalidInput(_))
    ));

    let stale = harness
        .application
        .purge_entity(
            genea_application::PurgeEntity {
                kind: EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: person.revision,
                confirmation: "PURGER".to_owned(),
            },
            &actor,
        )
        .await;
    assert!(matches!(
        stale,
        Err(genea_application::ApplicationError::Conflict(_))
    ));

    harness
        .application
        .purge_entity(
            genea_application::PurgeEntity {
                kind: EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: archived.revision,
                confirmation: "PURGER".to_owned(),
            },
            &actor,
        )
        .await
        .expect("purge unreferenced archived person");
    assert!(
        harness
            .store
            .get_person(&person.id)
            .await
            .expect("raw get")
            .is_none()
    );
    let audit = harness
        .store
        .audit_for(EntityKind::Person, person.id.as_str())
        .await
        .expect("audit");
    assert!(audit.iter().any(|entry| entry.action == "person.purge"));
}

#[tokio::test]
async fn purge_is_blocked_by_dependencies_and_removes_unshared_media_bytes() {
    let harness = harness().await;
    let actor = Actor::user();
    let demo = seed_demo(&harness.application).await.expect("seed demo");
    let root = harness
        .store
        .get_person(&demo.root)
        .await
        .expect("raw get")
        .expect("root");
    harness
        .application
        .archive_entity(
            genea_application::ArchiveEntity {
                kind: EntityKind::Person,
                id: demo.root.to_string(),
                expected_revision: root.revision,
                reason: Some("test purge".to_owned()),
            },
            &actor,
        )
        .await
        .expect("archive referenced person");
    let archived_root = harness
        .store
        .get_person(&demo.root)
        .await
        .expect("raw get")
        .expect("archived root");
    let blocked = harness
        .application
        .purge_entity(
            genea_application::PurgeEntity {
                kind: EntityKind::Person,
                id: demo.root.to_string(),
                expected_revision: archived_root.revision,
                confirmation: "PURGER".to_owned(),
            },
            &actor,
        )
        .await;
    assert!(matches!(
        blocked,
        Err(genea_application::ApplicationError::Conflict(_))
    ));
    assert!(
        harness
            .store
            .get_person(&demo.root)
            .await
            .expect("raw get")
            .is_some(),
        "blocked purge must not remove the row"
    );

    let media = harness
        .store
        .get_media(&demo.media)
        .await
        .expect("raw media")
        .expect("media");
    harness
        .application
        .archive_entity(
            genea_application::ArchiveEntity {
                kind: EntityKind::Media,
                id: demo.media.to_string(),
                expected_revision: media.revision,
                reason: None,
            },
            &actor,
        )
        .await
        .expect("archive media");
    let archived_media = harness
        .store
        .get_media(&demo.media)
        .await
        .expect("raw media")
        .expect("archived media");
    harness
        .application
        .purge_entity(
            genea_application::PurgeEntity {
                kind: EntityKind::Media,
                id: demo.media.to_string(),
                expected_revision: archived_media.revision,
                confirmation: "PURGER".to_owned(),
            },
            &actor,
        )
        .await
        .expect("purge media");
    assert!(
        harness
            .store
            .get_media(&demo.media)
            .await
            .expect("raw media")
            .is_none()
    );
    assert!(
        !harness
            .media
            .exists(&media.storage_key)
            .await
            .expect("media exists check"),
        "unshared media bytes must be removed after purge"
    );
}

#[tokio::test]
async fn purging_a_target_removes_media_links_without_deleting_the_media() {
    let harness = harness().await;
    let actor = Actor::user();
    let person = harness
        .application
        .create_person(
            NewPerson::simple("Personne Avec Portrait").expect("command"),
            &actor,
        )
        .await
        .expect("create person");
    let media = harness
        .application
        .add_media(
            genea_application::NewMedia {
                kind: genea_domain::MediaKind::Photograph,
                file_name: "portrait.png".to_owned(),
                mime_type: "image/png".to_owned(),
                bytes: b"\x89PNG\r\n\x1a\nportrait de test".to_vec(),
                caption: None,
                targets: vec![genea_domain::MediaTarget::Person(person.id.clone())],
            },
            &actor,
        )
        .await
        .expect("add media");
    assert_eq!(
        harness
            .store
            .targets_for_media(&media.id)
            .await
            .expect("targets")
            .len(),
        1
    );

    harness
        .application
        .archive_entity(
            genea_application::ArchiveEntity {
                kind: EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: person.revision,
                reason: None,
            },
            &actor,
        )
        .await
        .expect("archive person");
    let archived = harness
        .store
        .get_person(&person.id)
        .await
        .expect("raw get")
        .expect("archived person");
    harness
        .application
        .purge_entity(
            genea_application::PurgeEntity {
                kind: EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: archived.revision,
                confirmation: "PURGER".to_owned(),
            },
            &actor,
        )
        .await
        .expect("purge person");

    assert!(
        harness
            .store
            .get_media(&media.id)
            .await
            .expect("media row")
            .is_some(),
        "the media itself must survive the purge of one target"
    );
    assert!(
        harness
            .store
            .targets_for_media(&media.id)
            .await
            .expect("targets")
            .is_empty(),
        "the link to the purged target must be removed atomically"
    );
    assert!(
        harness
            .media
            .exists(&media.storage_key)
            .await
            .expect("media exists check"),
        "bytes must survive because the media row itself was not purged"
    );
}

#[tokio::test]
async fn concurrent_acceptances_apply_the_mutation_exactly_once() {
    let harness = harness().await;
    let proposal = harness
        .application
        .propose(
            ProposedMutation::CreatePerson(NewPerson::simple("Unique Test").expect("name")),
            None,
            "Deux approbations simultanées.",
            &Actor::new("user"),
        )
        .await
        .expect("propose");
    let actor = Actor::user();
    let (first, second) = tokio::join!(
        harness.application.accept_proposal(&proposal.id, &actor),
        harness.application.accept_proposal(&proposal.id, &actor),
    );
    assert_eq!(
        u8::from(first.is_ok()) + u8::from(second.is_ok()),
        1,
        "exactly one approval may win: {first:?} / {second:?}"
    );
    assert!(matches!(
        first.and(second),
        Err(genea_application::ApplicationError::ProposalNotPending(_))
    ));
    assert_eq!(harness.application.stats().await.expect("stats").people, 1);
    let stored = harness
        .application
        .proposal(&proposal.id)
        .await
        .expect("proposal")
        .expect("exists");
    assert_eq!(stored.proposal.status, ProposalStatus::Accepted);
}

#[tokio::test]
async fn purge_proposal_needs_the_confirmation_typed_at_acceptance() {
    let harness = harness().await;
    let actor = Actor::user();
    let person = harness
        .application
        .create_person(NewPerson::simple("À Purger").expect("command"), &actor)
        .await
        .expect("create");
    harness
        .application
        .archive_entity(
            genea_application::ArchiveEntity {
                kind: EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: person.revision,
                reason: None,
            },
            &actor,
        )
        .await
        .expect("archive");
    let archived = harness
        .application
        .export()
        .await
        .expect("export")
        .people
        .into_iter()
        .find(|candidate| candidate.id == person.id)
        .expect("archived person");
    let proposal = harness
        .application
        .propose(
            ProposedMutation::PurgeEntity(genea_application::PurgeEntity {
                kind: EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: archived.revision,
                confirmation: "PURGER".to_owned(),
            }),
            None,
            "Purge proposée par un modèle.",
            &Actor::ai("fake"),
        )
        .await
        .expect("propose");

    let refused = harness
        .application
        .accept_proposal(&proposal.id, &actor)
        .await;
    assert!(
        matches!(
            refused,
            Err(genea_application::ApplicationError::InvalidInput(_))
        ),
        "the word stored in the payload must not confirm the purge: {refused:?}"
    );
    let stored = harness
        .application
        .proposal(&proposal.id)
        .await
        .expect("proposal")
        .expect("exists");
    assert_eq!(stored.proposal.status, ProposalStatus::Pending);
    assert!(
        harness
            .application
            .export()
            .await
            .expect("export")
            .people
            .iter()
            .any(|candidate| candidate.id == person.id)
    );

    harness
        .application
        .accept_proposal_confirmed(&proposal.id, &actor, Some("PURGER"))
        .await
        .expect("confirmed purge");
    assert!(
        harness
            .application
            .export()
            .await
            .expect("export")
            .people
            .iter()
            .all(|candidate| candidate.id != person.id)
    );
}

#[tokio::test]
async fn staged_media_with_a_type_contradicting_its_bytes_is_refused() {
    let harness = harness().await;
    let actor = Actor::user();
    let person = harness
        .application
        .create_person(NewPerson::simple("Cible Média").expect("command"), &actor)
        .await
        .expect("create");
    let bytes = b"<html><body>hameconnage</body></html>".to_vec();
    let stored = harness
        .media
        .put(genea_storage_api::PutMedia {
            file_name: "page.html".to_owned(),
            mime_type: "text/html".to_owned(),
            bytes,
        })
        .await
        .expect("put");
    for mime_type in ["text/html", "image/png"] {
        let proposal = harness
            .application
            .propose(
                ProposedMutation::CreateMedia(genea_application::StagedMedia {
                    kind: genea_domain::MediaKind::Photograph,
                    file_name: "page.html".to_owned(),
                    mime_type: mime_type.to_owned(),
                    storage_key: stored.key.clone(),
                    content_hash: stored.content_hash.clone(),
                    byte_size: stored.byte_size,
                    caption: None,
                    targets: vec![genea_domain::MediaTarget::Person(person.id.clone())],
                }),
                None,
                "Média forgé.",
                &Actor::ai("fake"),
            )
            .await
            .expect("propose");
        let result = harness
            .application
            .accept_proposal(&proposal.id, &actor)
            .await;
        assert!(result.is_err(), "{mime_type} must be refused");
        let stored = harness
            .application
            .proposal(&proposal.id)
            .await
            .expect("proposal")
            .expect("exists");
        assert_eq!(stored.proposal.status, ProposalStatus::Failed);
    }
    assert_eq!(harness.application.stats().await.expect("stats").media, 0);
}

#[tokio::test]
async fn an_unreadable_proposal_is_listed_and_can_be_rejected() {
    use genea_storage_api::ProposalStore;

    let harness = harness().await;
    let valid = harness
        .application
        .propose(
            ProposedMutation::CreatePerson(NewPerson::simple("Lisible").expect("name")),
            None,
            "Proposition normale.",
            &Actor::new("user"),
        )
        .await
        .expect("propose");
    harness
        .store
        .save_proposal(&genea_storage_api::Proposal {
            id: "ancienne".to_owned(),
            conversation_id: None,
            title: "Ancien schéma".to_owned(),
            rationale: String::new(),
            payload: serde_json::json!({"mutation": {"type": "variante_supprimee"}}),
            status: ProposalStatus::Pending,
            actor: "ai:fake".to_owned(),
            created_at: chrono::Utc::now(),
            decided_at: None,
        })
        .await
        .expect("save");

    let listed = harness
        .application
        .list_proposals(Some(ProposalStatus::Pending))
        .await
        .expect("one unreadable payload must not hide the list");
    assert_eq!(listed.len(), 2);
    assert!(
        listed
            .iter()
            .any(|view| view.proposal.id == valid.id && view.mutation.is_some())
    );
    let unreadable = listed
        .iter()
        .find(|view| view.proposal.id == "ancienne")
        .expect("unreadable proposal");
    assert!(unreadable.mutation.is_none());
    assert_eq!(unreadable.kind_code(), "unreadable");

    assert!(
        harness
            .application
            .accept_proposal("ancienne", &Actor::user())
            .await
            .is_err()
    );
    harness
        .application
        .reject_proposal("ancienne", &Actor::user())
        .await
        .expect("an unreadable proposal can still be rejected");
}

#[tokio::test]
async fn a_structurally_invalid_mutation_is_not_stored_as_a_proposal() {
    let harness = harness().await;
    let result = harness
        .application
        .propose(
            ProposedMutation::CreatePerson(NewPerson {
                names: Vec::new(),
                sex: None,
                notes: None,
            }),
            None,
            "Personne sans nom.",
            &Actor::ai("fake"),
        )
        .await;
    assert!(result.is_err());
    assert!(
        harness
            .application
            .list_proposals(None)
            .await
            .expect("list")
            .is_empty()
    );
}

#[tokio::test]
async fn rejected_media_proposals_and_orphans_release_their_bytes() {
    let harness = harness().await;
    let actor = Actor::user();
    let person = harness
        .application
        .create_person(NewPerson::simple("Cible").expect("command"), &actor)
        .await
        .expect("create");
    let stage = |bytes: &'static [u8]| {
        let media = harness.media.clone();
        async move {
            media
                .put(genea_storage_api::PutMedia {
                    file_name: "scan.png".to_owned(),
                    mime_type: "image/png".to_owned(),
                    bytes: bytes.to_vec(),
                })
                .await
                .expect("put")
        }
    };
    let staged = stage(b"\x89PNG\r\n\x1a\nrejete").await;
    let orphan = stage(b"\x89PNG\r\n\x1a\norphelin").await;
    let proposal = harness
        .application
        .propose(
            ProposedMutation::CreateMedia(genea_application::StagedMedia {
                kind: genea_domain::MediaKind::Photograph,
                file_name: "scan.png".to_owned(),
                mime_type: "image/png".to_owned(),
                storage_key: staged.key.clone(),
                content_hash: staged.content_hash.clone(),
                byte_size: staged.byte_size,
                caption: None,
                targets: vec![genea_domain::MediaTarget::Person(person.id.clone())],
            }),
            None,
            "Téléversement.",
            &Actor::new("web:browser"),
        )
        .await
        .expect("propose");

    // While the proposal is open its bytes are referenced; the stray object is not.
    let dry_run = harness
        .application
        .collect_media_garbage(false, &actor)
        .await
        .expect("dry run");
    assert_eq!(dry_run.unreferenced, vec![orphan.key.clone()]);
    assert_eq!(dry_run.deleted, 0);
    assert!(harness.media.exists(&orphan.key).await.expect("exists"));

    harness
        .application
        .reject_proposal(&proposal.id, &actor)
        .await
        .expect("reject");
    assert!(
        !harness.media.exists(&staged.key).await.expect("exists"),
        "rejecting a media proposal must release its staged bytes"
    );

    let applied = harness
        .application
        .collect_media_garbage(true, &actor)
        .await
        .expect("gc");
    assert_eq!(applied.deleted, 1);
    assert!(!harness.media.exists(&orphan.key).await.expect("exists"));
}

#[tokio::test]
async fn a_proposal_pointing_to_an_unknown_person_is_refused_at_creation() {
    let harness = harness().await;
    let known = harness
        .application
        .create_person(
            NewPerson::simple("Connue").expect("command"),
            &Actor::user(),
        )
        .await
        .expect("create");
    let mut command = genea_application::NewEvent::new(genea_domain::EventKind::Birth);
    command.participants = vec![genea_domain::EventParticipant::new(
        genea_domain::PersonId::new("fautedefrappe").expect("id"),
        genea_domain::ParticipantRole::Subject,
    )];
    let refused = harness
        .application
        .propose(
            ProposedMutation::CreateEvent(command.clone()),
            None,
            "Identifiant mal saisi.",
            &Actor::new("web:browser"),
        )
        .await;
    assert!(
        matches!(
            refused,
            Err(genea_application::ApplicationError::NotFound { .. })
        ),
        "{refused:?}"
    );
    command.participants[0].person_id = known.id;
    harness
        .application
        .propose(
            ProposedMutation::CreateEvent(command),
            None,
            "Identifiant correct.",
            &Actor::new("web:browser"),
        )
        .await
        .expect("propose");
}

#[tokio::test]
async fn unions_are_followed_one_step_only_in_the_tree() {
    let harness = harness().await;
    let actor = Actor::user();
    let mut ids = Vec::new();
    for name in ["Racine", "Conjoint", "Autre Conjoint"] {
        ids.push(
            harness
                .application
                .create_person(NewPerson::simple(name).expect("command"), &actor)
                .await
                .expect("create")
                .id,
        );
    }
    for (left, right) in [(0, 1), (1, 2)] {
        let mut command =
            genea_application::NewRelationship::new(genea_domain::RelationshipKind::Spousal {
                kind: genea_domain::SpousalKind::Marriage,
            });
        command.participants = vec![
            genea_domain::RelationshipParticipant::new(
                ids[left].clone(),
                genea_domain::RelationshipRole::Spouse,
            ),
            genea_domain::RelationshipParticipant::new(
                ids[right].clone(),
                genea_domain::RelationshipRole::Spouse,
            ),
        ];
        harness
            .application
            .create_relationship(command, &actor)
            .await
            .expect("relationship");
    }
    let tree = harness.application.tree(&ids[0], 1).await.expect("tree");
    let names: Vec<_> = tree
        .nodes
        .iter()
        .map(|node| node.person.name.as_str())
        .collect();
    assert!(names.contains(&"Conjoint"), "{names:?}");
    assert!(
        !names.contains(&"Autre Conjoint"),
        "a spouse of a spouse is outside the requested tree: {names:?}"
    );
    assert!(
        tree.edges.iter().all(|edge| {
            tree.nodes.iter().any(|node| node.person.id == edge.from)
                && tree.nodes.iter().any(|node| node.person.id == edge.to)
        }),
        "every edge joins two returned nodes"
    );
}

#[tokio::test]
async fn only_known_kinds_of_actors_may_author_a_proposal() {
    let harness = harness().await;
    let mutation = || ProposedMutation::CreatePerson(NewPerson::simple("Acteur").expect("name"));
    for forged in ["user-approved:user:123", "admin", "ai:", ""] {
        let result = harness
            .application
            .propose(mutation(), None, "Acteur forgé.", &Actor::new(forged))
            .await;
        assert!(result.is_err(), "{forged:?} must not author a proposal");
    }
    for accepted in [Actor::user(), Actor::ai("fake"), Actor::new("web:browser")] {
        harness
            .application
            .propose(mutation(), None, "Acteur reconnu.", &accepted)
            .await
            .expect("propose");
    }
}

async fn person(harness: &Harness, name: &str) -> genea_domain::PersonId {
    harness
        .application
        .create_person(NewPerson::simple(name).expect("name"), &Actor::user())
        .await
        .expect("create person")
        .id
}

#[tokio::test]
async fn a_filiation_cycle_is_rejected() {
    let harness = harness().await;
    let alice = person(&harness, "Alice Cycle").await;
    let bruno = person(&harness, "Bruno Cycle").await;
    let parent = |parent: &genea_domain::PersonId, child: &genea_domain::PersonId| {
        let mut command =
            genea_application::NewRelationship::new(genea_domain::RelationshipKind::ParentChild {
                kind: genea_domain::ParentChildKind::Biological,
            });
        command.participants = vec![
            genea_domain::RelationshipParticipant::new(
                parent.clone(),
                genea_domain::RelationshipRole::Parent,
            ),
            genea_domain::RelationshipParticipant::new(
                child.clone(),
                genea_domain::RelationshipRole::Child,
            ),
        ];
        command
    };
    harness
        .application
        .create_relationship(parent(&alice, &bruno), &Actor::user())
        .await
        .expect("first filiation");

    // The direct inversion closes a cycle and must be refused.
    let inverted = harness
        .application
        .create_relationship(parent(&bruno, &alice), &Actor::user())
        .await;
    assert!(
        inverted.is_err(),
        "B parent of A when A parent of B is a cycle"
    );

    // A two-generation detour is equally cyclic.
    let celia = person(&harness, "Celia Cycle").await;
    harness
        .application
        .create_relationship(parent(&bruno, &celia), &Actor::user())
        .await
        .expect("second filiation");
    let indirect = harness
        .application
        .create_relationship(parent(&celia, &alice), &Actor::user())
        .await;
    assert!(
        indirect.is_err(),
        "a cycle through two generations is a cycle"
    );

    // A filiation that opens no cycle is still accepted.
    harness
        .application
        .create_relationship(parent(&alice, &celia), &Actor::user())
        .await
        .expect("non cyclic filiation");
}

#[tokio::test]
async fn composite_backup_carries_database_and_media_bytes() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed demo");

    let destination = harness.directory.path().join("backup");
    let report = harness
        .application
        .backup(&destination)
        .await
        .expect("composite backup");

    assert!(report.database.is_file(), "database copy must exist");
    assert!(destination.join("manifest.json").is_file());
    assert!(report.media_files >= 1, "the demo seeds one media");
    assert!(report.media_bytes > 0);

    // Every media key of the store must round-trip byte-for-byte through the
    // backup layout.
    for key in harness.media.list_keys().await.expect("list keys") {
        let backed_up = destination.join("media").join(&key);
        assert!(backed_up.is_file(), "missing media in backup: {key}");
        assert_eq!(
            std::fs::read(&backed_up).expect("read backup blob"),
            harness.media.get(&key).await.expect("read store blob"),
            "backup blob must be byte-identical for {key}"
        );
    }

    // The destination is protected against overwriting, like the bare-file
    // backup before it.
    let error = harness
        .application
        .backup(&destination)
        .await
        .expect_err("existing destination must be refused");
    assert!(error.to_string().contains("existe"));
}

/// AP-20: preview and import derive their counts from the same filter, so the
/// promised numbers and the applied numbers must agree on the same file —
/// both on an empty store and on a store that already holds the entities.
#[tokio::test]
async fn json_preview_and_import_reports_agree_with_skip_existing() {
    let source = harness().await;
    seed_demo(&source.application).await.expect("seed demo");
    let json = source
        .application
        .export_json_with_media(true)
        .await
        .expect("portable export");

    // Empty store: nothing skipped, identical counts.
    let restored = harness().await;
    let preview = restored
        .application
        .json_preview(&json, true)
        .await
        .expect("preview");
    let report = restored
        .application
        .import_json(&json, true)
        .await
        .expect("import");
    assert_eq!(preview.imported.people, report.imported.people);
    assert_eq!(preview.imported.events, report.imported.events);
    assert_eq!(
        preview.imported.relationships,
        report.imported.relationships
    );
    assert_eq!(preview.imported.sources, report.imported.sources);
    assert_eq!(preview.imported.assertions, report.imported.assertions);
    assert_eq!(preview.imported.media, report.imported.media);
    assert_eq!(preview.imported.media_links, report.imported.media_links);
    assert_eq!(preview.skipped_existing, report.skipped_existing);

    // Reimport over the same data: both paths must promise and apply zero
    // imports with the same skipped total.
    let preview = restored
        .application
        .json_preview(&json, true)
        .await
        .expect("preview over existing");
    let report = restored
        .application
        .import_json(&json, true)
        .await
        .expect("reimport");
    assert_eq!(preview.skipped_existing, report.skipped_existing);
    assert_eq!(preview.imported.people, 0);
    assert_eq!(report.imported.people, 0);
    assert_eq!(preview.imported.media_links, report.imported.media_links);
    assert_eq!(preview.skipped_existing, 44);
}
