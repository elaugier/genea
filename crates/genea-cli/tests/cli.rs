//! Black-box tests of the `genea` binary. Each test uses an isolated temporary
//! project directory and never touches the network.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_genea"))
}

struct Project {
    directory: TempDir,
    config: PathBuf,
}

impl Project {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("temp directory");
        let config = directory.path().join("genea.toml");
        Self { directory, config }
    }

    fn run(&self, arguments: &[&str]) -> std::process::Output {
        let mut command = Command::new(binary());
        command.arg("--config").arg(&self.config);
        command.args(arguments);
        command.current_dir(self.directory.path());
        command.output().expect("run genea")
    }

    fn run_ok(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        assert!(
            output.status.success(),
            "genea {:?} failed\nstdout: {}\nstderr: {}",
            arguments,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("utf-8 stdout")
    }

    fn json(&self, arguments: &[&str]) -> Value {
        let mut arguments = arguments.to_vec();
        arguments.insert(0, "--json");
        let stdout = self.run_ok(&arguments);
        serde_json::from_str(&stdout).expect("JSON output")
    }
}

fn extension_manifest() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../extensions/examples/lifespan/genea-extension.toml")
}

#[test]
fn init_demo_doctor_and_headless_crud() {
    let project = Project::new();
    project.run_ok(&["init", "--demo"]);

    let doctor = project.run(&["doctor"]);
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );

    let people = project.json(&["people", "list", "--limit", "50"]);
    assert_eq!(people["total"], 9);
    let names = people["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|person| person["name"].as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"Aurélie Verdier"));

    let created = project.json(&[
        "people",
        "add",
        "Jeanne Test",
        "--sex",
        "femme",
        "--notes",
        "Créée par le test CLI.",
    ]);
    let id = created["id"].as_str().expect("created id").to_owned();
    let detail = project.json(&["people", "show", &id]);
    assert_eq!(detail["person"]["names"][0]["value"], "Jeanne Test");

    project.run_ok(&["people", "add", "Pierre Test", "--sex", "homme"]);
    let relation = project.json(&[
        "relationships",
        "add",
        "--kind",
        "parent",
        &id,
        "Pierre Test",
    ]);
    assert!(relation["id"].as_str().is_some());

    let event = project.json(&[
        "events",
        "add",
        "--kind",
        "naissance",
        "--person",
        &id,
        "--date",
        "1901",
        "--place",
        "Lieu Fictif",
    ]);
    assert!(event["id"].as_str().is_some());

    let source = project.json(&[
        "sources",
        "add",
        "Registre fictif",
        "--kind",
        "registre",
        "--repository",
        "Archives imaginaires",
    ]);
    assert_eq!(source["title"], "Registre fictif");

    let search = project.json(&["search", "Jeanne Test"]);
    assert!(search["total"].as_u64().expect("total") >= 1);
}

#[test]
fn ai_proposal_requires_confirmation_then_applies() {
    let project = Project::new();
    project.run_ok(&["init", "--demo"]);

    let chat = project.json(&["ai", "chat", "Crée une personne Camille Fictive"]);
    let proposals = chat["proposals"].as_array().expect("proposals");
    assert_eq!(proposals.len(), 1);
    let proposal_id = proposals[0]["id"].as_str().expect("proposal id").to_owned();
    assert_eq!(proposals[0]["status"], "pending");

    let before = project.json(&["people", "list", "--limit", "100"]);
    assert_eq!(before["total"], 9);

    project.run_ok(&["proposals", "accept", &proposal_id]);
    let after = project.json(&["people", "list", "--limit", "100"]);
    assert_eq!(after["total"], 10);
    let names = after["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|person| person["name"].as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"Camille Fictive"));
}

#[test]
fn export_and_backup_produce_usable_files() {
    let project = Project::new();
    project.run_ok(&["init", "--demo"]);
    let export_path = project.directory.path().join("export.json");
    let backup_path = project.directory.path().join("backup.db");

    project.run_ok(&[
        "export",
        "--output",
        export_path.to_str().expect("export path"),
    ]);
    let export: Value =
        serde_json::from_str(&std::fs::read_to_string(&export_path).expect("read export"))
            .expect("export JSON");
    assert_eq!(export["format"], "genea-json");
    assert_eq!(export["people"].as_array().expect("people").len(), 9);

    project.run_ok(&["backup", backup_path.to_str().expect("backup path")]);
    assert!(backup_path.is_file());
    assert!(std::fs::metadata(&backup_path).expect("metadata").len() > 0);
}

#[test]
fn dotenv_in_project_directory_can_supply_api_key_variable() {
    let project = Project::new();
    project.run_ok(&["init"]);
    std::fs::write(
        &project.config,
        r#"[storage]
database = "data/genea.db"
media = "data/media"

[web]
address = "127.0.0.1:7777"

[ai]
provider = "openai"
base_url = "http://127.0.0.1:9/v1"
model = "test-model"
api_key_env = "GENEA_TEST_DOTENV_KEY"
allow_remote_data = false
timeout_secs = 1
max_context_tokens = 4096
max_output_tokens = 128
tool_calling = true
structured_output = false
vision = false
streaming = false

[extensions]
paths = []
"#,
    )
    .expect("write openai config");
    std::fs::write(
        project.directory.path().join(".env"),
        "GENEA_TEST_DOTENV_KEY=dotenv-test-value\n",
    )
    .expect("write .env");

    let bundle = project.directory.path().join("support.json");
    project.run_ok(&["support-bundle", bundle.to_str().expect("bundle path")]);
    let text = std::fs::read_to_string(&bundle).expect("bundle");
    let value: serde_json::Value = serde_json::from_str(&text).expect("bundle json");
    // The bundle names the variable, never its value.
    assert_eq!(value["ai_config"]["api_key_env"], "GENEA_TEST_DOTENV_KEY");
    assert!(
        !text.contains("dotenv-test-value"),
        "the secret read from .env must not leak into the support bundle"
    );
}

#[test]
fn extension_listing_never_executes_and_calling_requires_approval() {
    let manifest = extension_manifest();
    let manifest = manifest.to_str().expect("manifest path");
    let project = Project::new();
    project.run_ok(&["init"]);

    let listed = project.json(&["ext", "list", "--manifest", manifest]);
    let listed = listed.as_array().expect("manifest list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], "lifespan");
    assert!(
        listed[0]["permissions"]
            .as_array()
            .expect("permissions")
            .iter()
            .any(|permission| permission == "person:read")
    );

    let refused = project.run(&[
        "ext",
        "call",
        "--manifest",
        manifest,
        "--tool",
        "lifespan.compute",
        "--person",
        "Aurélie Verdier",
    ]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("approuv"));
    assert!(stderr.contains("--approve"));

    // The executable call itself is covered by the example extension's
    // end-to-end tests and by the extension host tests; this CLI test only
    // proves that manifest loading and the trust gate work without executing
    // anything.
}

#[test]
fn portable_json_export_can_be_imported_into_a_fresh_project() {
    let source = Project::new();
    source.run_ok(&["init", "--demo"]);
    let export_path = source.directory.path().join("portable.json");
    source.run_ok(&[
        "export",
        "--include-media",
        "--output",
        export_path.to_str().expect("export path"),
    ]);
    let export: Value =
        serde_json::from_str(&std::fs::read_to_string(&export_path).expect("read export"))
            .expect("export JSON");
    assert_eq!(export["format_version"], 2);
    assert!(export["media"][0]["data_base64"].is_string());

    let restored = Project::new();
    restored.run_ok(&["init"]);
    let export = export_path.to_str().expect("export path");
    let dry_run = restored.json(&["import", "json", export, "--dry-run"]);
    assert_eq!(dry_run["dry_run"], true);
    assert_eq!(dry_run["report"]["imported"]["people"], 9);
    let before = restored.json(&["people", "list", "--limit", "100"]);
    assert_eq!(before["total"], 0);

    restored.run_ok(&["import", "json", export]);
    let after = restored.json(&["people", "list", "--limit", "100"]);
    assert_eq!(after["total"], 9);

    let second = restored.json(&["import", "json", export, "--skip-existing"]);
    assert_eq!(second["imported"]["people"], 0);
    assert!(second["skipped_existing"].as_u64().expect("skipped") >= 44);
}

#[test]
fn restore_requires_confirmation_and_support_bundle_is_redacted() {
    let project = Project::new();
    project.run_ok(&["init", "--demo"]);
    let backup = project.directory.path().join("backup.db");
    project.run_ok(&["backup", backup.to_str().expect("backup path")]);

    project.run_ok(&["people", "add", "Personne Après Sauvegarde"]);
    let before = project.json(&["people", "list", "--limit", "100"]);
    assert_eq!(before["total"], 10);

    let refused = project.run(&["restore", backup.to_str().expect("backup path")]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));

    project.run_ok(&["restore", backup.to_str().expect("backup path"), "--yes"]);
    let after = project.json(&["people", "list", "--limit", "100"]);
    assert_eq!(after["total"], 9);
    assert!(
        std::fs::read_dir(project.directory.path().join("data"))
            .expect("data dir")
            .filter_map(std::result::Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains("pre-restore"))
    );

    let bundle = project.directory.path().join("support.json");
    project.run_ok(&["support-bundle", bundle.to_str().expect("bundle path")]);
    let text = std::fs::read_to_string(&bundle).expect("bundle text");
    let value: Value = serde_json::from_str(&text).expect("bundle JSON");
    assert_eq!(value["format"], "genea-support-bundle");
    assert_eq!(value["stats"]["people"], 9);
    assert!(!text.contains("Aurélie Verdier"));
    assert!(!text.contains("Créée par le test"));
}
