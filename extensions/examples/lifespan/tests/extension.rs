//! End-to-end test of the stdio extension protocol, using this package's own
//! binary as the child process.

use std::path::PathBuf;

use chrono::Utc;
use genea_application::PersonDetail;
use genea_domain::{Person, PersonId, PersonName};
use genea_extensions::{ExtensionHost, ExtensionManifest, TrustDecision};
use serde_json::json;

const MANIFEST: &str = r#"
[extension]
id = "lifespan"
name = "Durée de vie (exemple)"
version = "0.1.0"
protocol_version = 1
entrypoint = "genea-extension-lifespan"
permissions = ["person:read", "event:read"]
"#;

fn binary(name: &str) -> PathBuf {
    let env = format!("CARGO_BIN_EXE_{name}");
    PathBuf::from(std::env::var(&env).unwrap_or_else(|_| panic!("missing {env}")))
}

fn test_binary() -> PathBuf {
    binary("genea-extension-lifespan")
}

fn manifest_with(directory: &tempfile::TempDir, permissions: &str) -> ExtensionManifest {
    let text = MANIFEST.replace(
        "permissions = [\"person:read\", \"event:read\"]",
        permissions,
    );
    let path = directory.path().join("genea-extension.toml");
    std::fs::write(&path, text).expect("manifest");
    ExtensionManifest::load(&path).expect("valid manifest")
}

fn manifest(directory: &tempfile::TempDir) -> ExtensionManifest {
    manifest_with(directory, "permissions = [\"person:read\", \"event:read\"]")
}

fn person_detail() -> PersonDetail {
    let person = Person::new(
        PersonId::from_trusted("p-test"),
        vec![PersonName::simple("Test Permission").expect("name")],
        None,
        None,
        Utc::now(),
    )
    .expect("person");
    PersonDetail {
        events_total: 0,
        relationships_total: 0,
        person,
        events: Vec::new(),
        relationships: Vec::new(),
        assertions: Vec::new(),
        media: Vec::new(),
    }
}

#[tokio::test]
async fn denied_extensions_are_never_spawned() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let error = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Denied,
        Some(&test_binary()),
    )
    .expect_err("must be denied");
    assert!(error.to_string().contains("non approuvée"));
}

#[tokio::test]
async fn lifespan_extension_computes_an_age_end_to_end() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let mut host = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Approved,
        Some(&test_binary()),
    )
    .expect("launch");
    let info = host.initialize().await.expect("initialize");
    assert_eq!(info.extension.id, "lifespan");
    assert_eq!(info.protocol_version, 1);

    let tools = host.list_tools().await.expect("tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "lifespan.compute");
    assert_eq!(tools[0].input_schema["type"], "object");

    let result = host
        .call_tool(
            "lifespan.compute",
            json!({
                "person": {"id": "p1", "name": "Marcel Verdier"},
                "events": [
                    {"kind": "birth", "date": {"from": {"year": 1932, "month": 4, "day": 12}, "qualifier": "exact"}},
                    {"kind": "death", "date": {"from": {"year": 2008, "month": 1, "day": 16}, "qualifier": "exact"}}
                ]
            }),
        )
        .await
        .expect("call");
    assert!(!result.is_error, "{}", result.text());
    assert!(result.text().contains("75 ans"), "{}", result.text());
    let structured = result.structured.expect("structured output");
    assert_eq!(structured["status"], "ok");
    assert_eq!(structured["age_years"], 75);
    assert_eq!(structured["precision"], "exact");
    assert!(structured["age_days"].as_i64().expect("days") > 27_000);

    host.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn missing_dates_are_reported_without_inventing_an_age() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let mut host = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Approved,
        Some(&test_binary()),
    )
    .expect("launch");
    host.initialize().await.expect("initialize");
    let result = host
        .call_tool(
            "lifespan.compute",
            json!({
                "person": {"id": "p2", "name": "Jeanne Inconnue"},
                "events": [
                    {"kind": "birth", "date": {"from": {"year": 1800}, "qualifier": "about"}}
                ]
            }),
        )
        .await
        .expect("call");
    let structured = result.structured.as_ref().expect("structured");
    assert_eq!(structured["status"], "insufficient_data");
    assert_eq!(structured["birth"], "1800");
    assert!(structured["age_years"].is_null());
    assert!(result.text().contains("incalculable"));
    host.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn unknown_tools_return_a_json_rpc_error() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let mut host = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Approved,
        Some(&test_binary()),
    )
    .expect("launch");
    host.initialize().await.expect("initialize");
    let error = host
        .call_tool("lifespan.explode", json!({}))
        .await
        .expect_err("must fail");
    assert!(error.to_string().contains("inconnu"));
    host.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn person_tools_require_both_read_permissions() {
    for permissions in ["permissions = []", "permissions = [\"person:read\"]"] {
        let directory = tempfile::tempdir().expect("dir");
        let manifest = manifest_with(&directory, permissions);
        let mut host = ExtensionHost::launch_with_entrypoint(
            manifest,
            TrustDecision::Approved,
            Some(&test_binary()),
        )
        .expect("launch");
        host.initialize().await.expect("initialize");
        let detail = person_detail();
        let error = host
            .call_person_tool("lifespan.compute", &detail)
            .await
            .expect_err("missing permission must be denied");
        assert!(
            error.to_string().contains("permission refusée"),
            "permissions {permissions}: {error}"
        );
        host.shutdown().await.expect("shutdown");
    }
}

#[tokio::test]
async fn tools_cannot_be_used_before_initialize() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let mut host = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Approved,
        Some(&test_binary()),
    )
    .expect("launch");
    let error = host
        .list_tools()
        .await
        .expect_err("list before initialize must fail");
    assert!(error.to_string().contains("initialize"), "{error}");
    host.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn initialize_cannot_run_twice() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let mut host = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Approved,
        Some(&test_binary()),
    )
    .expect("launch");
    host.initialize().await.expect("first initialize");
    let error = host.initialize().await.expect_err("second initialize");
    assert!(error.to_string().contains("déjà initialisée"), "{error}");
    host.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn unsupported_protocol_versions_are_rejected() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let mut host = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Approved,
        Some(&binary("badproto")),
    )
    .expect("launch");
    let error = host.initialize().await.expect_err("must fail");
    assert!(error.to_string().contains("protocole"), "{error}");
    drop(host);
}

#[tokio::test]
async fn a_different_extension_identity_is_rejected() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let mut host = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Approved,
        Some(&binary("wrongid")),
    )
    .expect("launch");
    let error = host.initialize().await.expect_err("must fail");
    assert!(error.to_string().contains("incohérente"), "{error}");
    drop(host);
}

#[tokio::test]
async fn an_extension_that_exits_is_reported() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let mut host = ExtensionHost::launch_with_entrypoint(
        manifest,
        TrustDecision::Approved,
        Some(&binary("silent")),
    )
    .expect("launch");
    let error = host.initialize().await.expect_err("must fail");
    assert!(error.to_string().contains("sortie"), "{error}");
    drop(host);
}

#[tokio::test]
async fn a_missing_entrypoint_is_an_error() {
    let directory = tempfile::tempdir().expect("dir");
    let manifest = manifest(&directory);
    let missing = directory.path().join("does-not-exist-xyz");
    let error =
        ExtensionHost::launch_with_entrypoint(manifest, TrustDecision::Approved, Some(&missing))
            .expect_err("must fail");
    assert!(error.to_string().contains("introuvable"), "{error}");
}
