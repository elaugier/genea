//! End-to-end GEDCOM export round trip: the seeded demo store is exported as
//! GEDCOM, the text is re-imported into a second, empty `SQLite` store, and the
//! surviving data is compared with what GEDCOM can represent.

use std::sync::Arc;

use genea_application::Application;
use genea_application::demo::seed_demo;
use genea_media_local::LocalMediaStore;
use genea_storage_sqlite::SqliteStore;
use tempfile::TempDir;

async fn store(path: std::path::PathBuf, media_root: std::path::PathBuf) -> Arc<Application> {
    let sqlite = Arc::new(SqliteStore::open(&path).expect("sqlite"));
    let media = Arc::new(
        LocalMediaStore::open(media_root)
            .await
            .expect("media store"),
    );
    let application = Arc::new(Application::new(
        sqlite.clone(),
        media,
        sqlite.clone(),
        sqlite.clone(),
        sqlite,
    ));
    application.migrate().await.expect("migrations");
    application
}

#[tokio::test]
async fn exported_gedcom_round_trips_into_a_fresh_store() {
    let directory = TempDir::new().expect("temp directory");
    let source = store(
        directory.path().join("source.db"),
        directory.path().join("source-media"),
    )
    .await;
    seed_demo(&source).await.expect("seed demo");

    let (text, warnings) = source.export_gedcom().await.expect("export gedcom");
    // The demo contains two sibling relationships and one media file, which
    // GEDCOM does not describe: each loss is reported, nothing else is.
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| warning.contains("ne décrit pas « sibling"))
            .count(),
        2,
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|warning| warning.contains("média")),
        "{warnings:?}"
    );
    assert!(text.starts_with("0 HEAD"));
    assert!(text.ends_with("0 TRLR"));

    let parsed = genea_application::parse_gedcom(&text, chrono::Utc::now(), "roundtrip.ged")
        .expect("parse exported text");
    // Dates, names and places must all survive the textual encoding.
    let date_warnings: Vec<_> = parsed
        .warnings
        .iter()
        .filter(|warning| warning.contains("date"))
        .collect();
    assert!(date_warnings.is_empty(), "{date_warnings:?}");
    assert_eq!(parsed.stats.people, 9);
    assert_eq!(parsed.stats.events, 13);
    assert_eq!(parsed.stats.relationships, 12);
    assert_eq!(parsed.stats.sources, 3);

    let target = store(
        directory.path().join("target.db"),
        directory.path().join("target-media"),
    )
    .await;
    let report = target
        .import_gedcom(parsed, false)
        .await
        .expect("import exported gedcom");
    assert_eq!(report.imported.people, 9);
    assert_eq!(report.imported.events, 13);
    assert_eq!(report.imported.relationships, 12);
    assert_eq!(report.imported.sources, 3);
    assert_eq!(report.imported.assertions, 3);

    let stats = target.stats().await.expect("target stats");
    assert_eq!(stats.people, 9);
    assert_eq!(stats.events, 13);
    assert_eq!(stats.relationships, 12);
    assert_eq!(stats.sources, 3);
    assert_eq!(stats.assertions, 3);

    // A person survives with names, sex, notes, events and filiations.
    let person = target
        .find_person_by_name("Aurélie Verdier")
        .await
        .expect("search")
        .expect("reimported person");
    let detail = target
        .person_detail(&person.id)
        .await
        .expect("person detail");
    assert_eq!(detail.person.display_name(), "Aurélie Verdier");
    assert!(
        detail
            .person
            .notes
            .as_deref()
            .is_some_and(|notes| notes.contains("démonstration"))
    );
    assert!(
        detail
            .events
            .iter()
            .any(|view| view.event.kind.code().contains("birth"))
    );
}
