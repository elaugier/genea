//! HTTP-level tests for the loopback web interface. No network access is
//! required: the router is exercised in-process.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use genea_ai_fake::FakeProvider;
use genea_application::Application;
use genea_application::demo::seed_demo;
use genea_media_local::LocalMediaStore;
use genea_orchestrator::Orchestrator;
use genea_storage_sqlite::SqliteStore;
use genea_web::router;
use tempfile::TempDir;
use tower::ServiceExt;

struct Harness {
    application: Arc<Application>,
    root_id: String,
    media_id: String,
    _directory: TempDir,
}

async fn empty_application(directory: &TempDir) -> Arc<Application> {
    let store = Arc::new(SqliteStore::open_in_memory().expect("in-memory sqlite"));
    let media = Arc::new(
        LocalMediaStore::open(directory.path().join("media"))
            .await
            .expect("local media store"),
    );
    let application = Arc::new(Application::new(
        store.clone(),
        media,
        store.clone(),
        store.clone(),
        store,
    ));
    application.migrate().await.expect("migrations");
    application
}

async fn harness() -> Harness {
    let directory = tempfile::tempdir().expect("temp directory");
    let application = empty_application(&directory).await;
    let demo = seed_demo(&application).await.expect("demo seed");
    Harness {
        application,
        root_id: demo.root.to_string(),
        media_id: demo.media.to_string(),
        _directory: directory,
    }
}

fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header(header::HOST, "127.0.0.1:7777")
        .body(Body::empty())
        .expect("request")
}

async fn json_response(harness: &Harness, uri: &str) -> (StatusCode, serde_json::Value) {
    let response = router(Arc::clone(&harness.application))
        .oneshot(get(uri))
        .await
        .expect("router response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body bytes");
    let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, value)
}

#[tokio::test]
async fn stats_and_people_are_exposed() {
    let harness = harness().await;
    let (status, stats) = json_response(&harness, "/api/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stats["people"], 9);
    assert_eq!(stats["sources"], 3);

    let (status, people) = json_response(&harness, "/api/people?limit=20").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(people["items"].as_array().expect("items").len(), 9);
    assert!(people["items"][0].get("id").is_some());
}

#[tokio::test]
async fn person_detail_tree_timeline_and_media_are_exposed() {
    let harness = harness().await;
    let (status, detail) =
        json_response(&harness, &format!("/api/people/{}", harness.root_id)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["person"]["names"][0]["value"], "Aurélie Verdier");
    assert!(!detail["events"].as_array().expect("events").is_empty());

    let (status, tree) = json_response(
        &harness,
        &format!("/api/people/{}/tree?depth=3", harness.root_id),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(tree["nodes"].as_array().expect("nodes").len() >= 7);
    assert!(!tree["edges"].as_array().expect("edges").is_empty());

    let (status, timeline) = json_response(&harness, "/api/timeline?limit=100").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!timeline["entries"].as_array().expect("entries").is_empty());

    let response = router(Arc::clone(&harness.application))
        .oneshot(get(&format!("/api/media/{}", harness.media_id)))
        .await
        .expect("media response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/octet-stream"),
        "a type outside the display allowlist is served as opaque bytes"
    );
    assert!(
        response
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("attachment")),
        "a type outside the display allowlist must never render inline"
    );
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("media bytes");
    assert!(String::from_utf8_lossy(&bytes).contains("démonstration"));
}

#[tokio::test]
async fn pending_demo_proposal_is_listed() {
    let harness = harness().await;
    let (status, proposals) = json_response(&harness, "/api/proposals?status=pending").await;
    assert_eq!(status, StatusCode::OK);
    let proposals = proposals.as_array().expect("proposals");
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0]["proposal"]["status"], "pending");
    assert_eq!(proposals[0]["proposal"]["actor"], "ai:fake");
}

#[tokio::test]
async fn unknown_person_is_a_json_404() {
    let harness = harness().await;
    let (status, body) = json_response(&harness, "/api/people/personne-inexistante").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        body["error"]
            .as_str()
            .expect("error")
            .contains("introuvable")
    );
}

#[tokio::test]
async fn origin_is_checked_fail_closed_and_refusals_keep_security_headers() {
    let harness = harness().await;
    let with_origin = |origin: &'static [u8]| {
        Request::builder()
            .uri("/api/stats")
            .header(header::HOST, "127.0.0.1:7777")
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .expect("request")
    };
    for origin in [&b"http://127.0.0.1:7777"[..], b"HTTP://localhost:7777"] {
        let response = router(Arc::clone(&harness.application))
            .oneshot(with_origin(origin))
            .await
            .expect("router response");
        assert_eq!(response.status(), StatusCode::OK, "{origin:?}");
    }
    for origin in [
        &b"http://127.0.0.1:7777\xff"[..],
        b"null",
        b"ftp://localhost",
    ] {
        let response = router(Arc::clone(&harness.application))
            .oneshot(with_origin(origin))
            .await
            .expect("router response");
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{origin:?}");
        for name in [
            header::CONTENT_SECURITY_POLICY,
            header::X_CONTENT_TYPE_OPTIONS,
            header::X_FRAME_OPTIONS,
            header::REFERRER_POLICY,
            header::CACHE_CONTROL,
        ] {
            assert!(
                response.headers().contains_key(&name),
                "a refusal must carry {name}"
            );
        }
    }
}

#[tokio::test]
async fn non_loopback_host_and_origin_are_rejected() {
    let harness = harness().await;

    let response = router(Arc::clone(&harness.application))
        .oneshot(
            Request::builder()
                .uri("/api/stats")
                .header(header::HOST, "genea.example.com")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router response");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = router(Arc::clone(&harness.application))
        .oneshot(
            Request::builder()
                .uri("/api/stats")
                .header(header::HOST, "127.0.0.1:7777")
                .header(header::ORIGIN, "https://evil.example.com")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router response");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = router(Arc::clone(&harness.application))
        .oneshot(get("/"))
        .await
        .expect("router response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|value| value.to_str().ok()),
        Some(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
        )
    );
}

#[tokio::test]
async fn serving_on_a_public_address_is_refused_before_binding() {
    let harness = harness().await;
    let error = genea_web::serve(
        Arc::clone(&harness.application),
        "0.0.0.0:0".parse().expect("address"),
    )
    .await
    .expect_err("public bind must fail");
    assert!(matches!(error, genea_web::WebError::NonLoopback(_)));
}

// ------------------------------------------------------------------ writes

fn post(uri: &str, token: Option<&str>, body: &serde_json::Value) -> Request<Body> {
    let builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::HOST, "127.0.0.1:7777")
        .header(header::CONTENT_TYPE, "application/json");
    let builder = match token {
        Some(token) => builder.header("x-genea-write", token),
        None => builder,
    };
    builder.body(Body::from(body.to_string())).expect("request")
}

async fn oneshot_json(
    application: &Router,
    request: Request<Body>,
) -> (StatusCode, serde_json::Value) {
    let response = application
        .clone()
        .oneshot(request)
        .await
        .expect("router response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body bytes");
    let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, value)
}

fn chat_app(harness: &Harness) -> Router {
    let orchestrator = Arc::new(Orchestrator::new(
        Arc::clone(&harness.application),
        Arc::new(FakeProvider::new()),
    ));
    genea_web::router_with_chat(Arc::clone(&harness.application), orchestrator)
}

async fn write_token(app: &Router) -> String {
    let (status, value) = oneshot_json(app, get("/api/write-token")).await;
    assert_eq!(status, StatusCode::OK);
    value["token"].as_str().expect("token").to_owned()
}

#[tokio::test]
async fn companion_serves_results_without_web_chat_or_proposal_decisions() {
    let harness = harness().await;
    let app = genea_web::workspace_router(
        harness.application.clone(),
        None,
        genea_web::Workspace::Companion { demo: true },
    );
    let (status, workspace) = oneshot_json(&app, get("/api/workspace")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(workspace["workspace"]["kind"], "companion");
    let token = write_token(&app).await;
    for path in ["/api/chat", "/api/proposals/placeholder/accept"] {
        let (status, _) =
            oneshot_json(&app, post(path, Some(&token), &serde_json::json!({}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, tree) = oneshot_json(
        &app,
        get(&format!("/api/people/{}/tree?depth=3", harness.root_id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tree["root"]["id"], harness.root_id);
}

async fn oneshot_text(app: &Router, request: Request<Body>) -> (StatusCode, String, String) {
    let response = app.clone().oneshot(request).await.expect("router response");
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body bytes");
    (
        status,
        content_type,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

fn person_mutation(name: &str) -> serde_json::Value {
    serde_json::json!({
        "mutation": {
            "type": "create_person",
            "command": {
                "names": [{"value": name, "kind": "birth", "is_primary": true}],
                "sex": "female",
                "notes": "proposée depuis le navigateur"
            }
        }
    })
}

#[tokio::test]
async fn web_files_require_a_token_and_restore_media_in_a_new_tree() {
    fn file_request(path: &str, token: &str, content: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(path)
            .header(header::HOST, "127.0.0.1:7777")
            .header("x-genea-write", token)
            .body(Body::from(content.to_owned()))
            .expect("file request")
    }

    let source = harness().await;
    let source_router = router(source.application.clone());
    let token = write_token(&source_router).await;
    let gedcom = "\u{feff}0 HEAD\n0 @I41@ INDI\n1 NAME Zoé /Exemple/\n0 @M1@ OBJE\n0 TRLR\n";
    let preview = "/api/files/gedcom/preview";
    let apply = "/api/files/gedcom/apply";
    let (status, _) = oneshot_json(&source_router, file_request(apply, "", gedcom)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, report) =
        oneshot_json(&source_router, file_request(preview, &token, gedcom)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["counts"]["people"], 1);
    assert_eq!(report["warnings"][0], "enregistrement « OBJE » ignoré");
    assert_eq!(source.application.stats().await.expect("stats").people, 9);
    let (status, _) = oneshot_json(&source_router, file_request(apply, &token, gedcom)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(source.application.stats().await.expect("stats").people, 10);

    let (status, _, backup) = oneshot_text(
        &source_router,
        file_request("/api/files/backup", &token, ""),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let directory = tempfile::tempdir().expect("destination directory");
    let restored = empty_application(&directory).await;
    let destination_router = router(restored.clone());
    let token = write_token(&destination_router).await;
    let preview = "/api/files/backup/preview";
    let request = file_request(preview, &token, &backup);
    let (status, report) = oneshot_json(&destination_router, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["counts"]["media"], 1);
    assert_eq!(restored.stats().await.expect("stats").people, 0);
    let (status, _) = oneshot_json(
        &destination_router,
        file_request("/api/files/backup/apply", &token, &backup),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(restored.stats().await.expect("stats").people, 10);
    let (status, media_type, _) = oneshot_text(
        &destination_router,
        get(&format!("/api/media/{}", source.media_id)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(media_type, "application/octet-stream");
    let (status, _) =
        oneshot_json(&destination_router, file_request(preview, &token, &backup)).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn web_proposals_require_a_token_and_apply_only_on_accept() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));

    let (status, token_value) = oneshot_json(&app, get("/api/write-token")).await;
    assert_eq!(status, StatusCode::OK);
    let token = token_value["token"].as_str().expect("token").to_owned();
    assert!(!token.is_empty());

    let before = harness.application.stats().await.expect("stats").people;

    // A missing or wrong token never records a proposal.
    let (status, _) = oneshot_json(
        &app,
        post("/api/proposals", None, &person_mutation("Jules Web")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = oneshot_json(
        &app,
        post(
            "/api/proposals",
            Some("00000000000000000000000000000000"),
            &person_mutation("Jules Web"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        harness.application.stats().await.expect("stats").people,
        before
    );

    // With the token: a pending proposal attributed to the web session.
    let (status, view) = oneshot_json(
        &app,
        post(
            "/api/proposals",
            Some(&token),
            &person_mutation("Jules Web"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let id = view["proposal"]["id"].as_str().expect("id").to_owned();
    assert_eq!(view["proposal"]["status"], "pending");
    assert_eq!(view["proposal"]["actor"], "web:browser");
    assert_eq!(
        harness.application.stats().await.expect("stats").people,
        before
    );

    // Acceptance also needs the token, then applies the mutation once.
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            None,
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, view) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["proposal"]["status"], "accepted");
    assert_eq!(
        harness.application.stats().await.expect("stats").people,
        before + 1
    );

    // Already decided: a second decision is a conflict.
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // The audit trail keeps both origins.
    let (_, audit) = oneshot_json(&app, get("/api/audit?limit=200")).await;
    let audit = audit.to_string();
    assert!(audit.contains("web:browser"));
}

#[tokio::test]
async fn browser_forms_create_relationship_event_and_source_proposals() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;

    let (_, people) = oneshot_json(&app, get("/api/people?limit=20")).await;
    let other = people["items"]
        .as_array()
        .expect("people")
        .iter()
        .find_map(|person| {
            let id = person["id"].as_str()?;
            (id != harness.root_id).then(|| id.to_owned())
        })
        .expect("a second person");
    let before = harness.application.stats().await.expect("stats");

    let relationship = serde_json::json!({
        "mutation": {
            "type": "create_relationship",
            "command": {
                "kind": {"type": "parent_child", "kind": "biological"},
                "participants": [
                    {"person_id": harness.root_id, "role": "parent"},
                    {"person_id": other, "role": "child"}
                ],
                "start_date": "vers 1900",
                "end_date": null,
                "notes": "formulaire web"
            }
        },
        "rationale": "Relation proposée depuis le navigateur."
    });
    let (status, view) =
        oneshot_json(&app, post("/api/proposals", Some(&token), &relationship)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let id = view["proposal"]["id"].as_str().expect("id").to_owned();
    assert_eq!(view["mutation"]["type"], "create_relationship");
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        harness
            .application
            .stats()
            .await
            .expect("stats")
            .relationships,
        before.relationships + 1
    );

    let event = serde_json::json!({
        "mutation": {
            "type": "create_event",
            "command": {
                "kind": "residence",
                "date": "entre 1900 et 1910",
                "place": "Lyon",
                "participants": [
                    {"person_id": harness.root_id, "role": "subject"}
                ],
                "description": "Domicile attesté"
            }
        }
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &event)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let id = view["proposal"]["id"].as_str().expect("id").to_owned();
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        harness.application.stats().await.expect("stats").events,
        before.events + 1
    );

    let source = serde_json::json!({
        "mutation": {
            "type": "create_source",
            "command": {
                "kind": "archive",
                "title": "Registre des naissances de Lyon",
                "archive_reference": "3E 42",
                "repository": "Archives municipales de Lyon",
                "description": null,
                "url": "https://archives.example.org/3E42",
                "consultation_notes": null
            }
        }
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &source)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let id = view["proposal"]["id"].as_str().expect("id").to_owned();
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        harness.application.stats().await.expect("stats").sources,
        before.sources + 1
    );
}

#[tokio::test]
async fn invalid_form_dates_and_urls_are_rejected_before_any_proposal() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let before = harness.application.stats().await.expect("stats");

    let bad_date = serde_json::json!({
        "mutation": {
            "type": "create_event",
            "command": {
                "kind": "birth",
                "date": "pas une date",
                "participants": [
                    {"person_id": harness.root_id, "role": "subject"}
                ]
            }
        }
    });
    let (status, body) = oneshot_json(&app, post("/api/proposals", Some(&token), &bad_date)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .expect("error")
            .to_lowercase()
            .contains("date"),
        "{body}"
    );

    let bad_url = serde_json::json!({
        "mutation": {
            "type": "create_source",
            "command": {
                "kind": "document",
                "title": "Source invalide",
                "url": "javascript:alert(1)"
            }
        }
    });
    // The domain rules run when the proposal is created: an URL that can
    // never be accepted is refused immediately, not stored as actionable.
    let (status, body) = oneshot_json(&app, post("/api/proposals", Some(&token), &bad_url)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"].as_str().expect("error").contains("http://"),
        "{body}"
    );

    assert_eq!(
        harness
            .application
            .stats()
            .await
            .expect("stats")
            .schema_version,
        before.schema_version
    );
    assert_eq!(
        harness.application.stats().await.expect("stats").sources,
        before.sources
    );
    let (_, proposals) = oneshot_json(&app, get("/api/proposals?status=pending")).await;
    assert_eq!(proposals.as_array().expect("proposals").len(), 1);
    let (_, all) = oneshot_json(&app, get("/api/proposals")).await;
    assert!(all.as_array().expect("proposals").iter().all(|view| {
        !view["proposal"]["title"]
            .as_str()
            .is_some_and(|title| title.contains("Source invalide"))
    }));
}

#[tokio::test]
async fn chat_streams_a_reply_and_leaves_writes_as_proposals() {
    let harness = harness().await;
    let app = chat_app(&harness);
    let token = write_token(&app).await;
    let before_people = harness.application.stats().await.expect("stats").people;

    let (status, _, _) = oneshot_text(
        &app,
        post("/api/chat", None, &serde_json::json!({"message": "aide"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _, body) = oneshot_text(
        &app,
        post(
            "/api/chat",
            Some(&token),
            &serde_json::json!({"message": "   "}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("vide"), "{body}");

    let (status, content_type, body) = oneshot_text(
        &app,
        post(
            "/api/chat",
            Some(&token),
            &serde_json::json!({"message": "crée une personne Jeanne Web"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type.starts_with("text/event-stream"),
        "{content_type}"
    );
    assert!(body.contains("event: delta"), "{body}");
    assert!(body.contains("event: done"), "{body}");
    assert!(body.contains("Jeanne Web"), "{body}");
    assert_eq!(
        harness.application.stats().await.expect("stats").people,
        before_people
    );

    let (_, proposals) = oneshot_json(&app, get("/api/proposals?status=pending")).await;
    let proposals = proposals.as_array().expect("proposals");
    assert_eq!(proposals.len(), 2);
    assert!(proposals.iter().any(|view| {
        view["proposal"]["actor"] == "ai:fake"
            && view["proposal"]["title"]
                .as_str()
                .is_some_and(|title| title.contains("Jeanne Web"))
    }));
}

#[tokio::test]
async fn chat_is_unavailable_without_an_orchestrator() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let (status, body) = oneshot_json(
        &app,
        post(
            "/api/chat",
            Some(&token),
            &serde_json::json!({"message": "aide"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["error"].as_str().expect("error").contains("assistant"));
}

#[tokio::test]
async fn rejected_web_proposals_write_nothing() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let (_, token_value) = oneshot_json(&app, get("/api/write-token")).await;
    let token = token_value["token"].as_str().expect("token").to_owned();

    let before = harness.application.stats().await.expect("stats").people;
    let (status, view) = oneshot_json(
        &app,
        post(
            "/api/proposals",
            Some(&token),
            &person_mutation("Camille Rejet"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = view["proposal"]["id"].as_str().expect("id").to_owned();

    let (status, view) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/reject"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["proposal"]["status"], "rejected");
    assert_eq!(
        harness.application.stats().await.expect("stats").people,
        before
    );
}

#[tokio::test]
async fn oversized_write_bodies_are_rejected_before_parsing() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let filler = "x".repeat(300 * 1024);
    let payload = serde_json::json!({
        "mutation": person_mutation("Trop Grand")["mutation"],
        "rationale": filler,
    })
    .to_string();
    let request = Request::builder()
        .method("POST")
        .uri("/api/proposals")
        .header(header::HOST, "127.0.0.1:7777")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-genea-write", token)
        .body(Body::from(payload))
        .expect("request");
    let response = app.oneshot(request).await.expect("router response");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn write_token_bruteforce_is_rate_limited() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let wrong = Some("00000000000000000000000000000000");

    for _ in 0..120 {
        let (status, _) = oneshot_json(
            &app,
            post("/api/proposals", wrong, &person_mutation("Bruteforce")),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, body) = oneshot_json(
        &app,
        post("/api/proposals", wrong, &person_mutation("Bruteforce")),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(body["error"].as_str().expect("error").contains("trop"));
}

#[tokio::test]
async fn persisted_conversations_can_be_listed_and_reloaded() {
    let harness = harness().await;
    let app = chat_app(&harness);
    let token = write_token(&app).await;

    let (status, _, body) = oneshot_text(
        &app,
        post(
            "/api/chat",
            Some(&token),
            &serde_json::json!({"message": "crée une personne Conversation Web"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A fresh router simulates a browser reload. The conversation history is
    // application state, not page memory, so it remains available.
    let reloaded = router(Arc::clone(&harness.application));
    let (status, page) = oneshot_json(&reloaded, get("/api/conversations?limit=20")).await;
    assert_eq!(status, StatusCode::OK);
    let conversations = page["items"].as_array().expect("conversations");
    let conversation = conversations
        .iter()
        .find(|conversation| {
            conversation["title"]
                .as_str()
                .is_some_and(|title| title.contains("Conversation Web"))
        })
        .expect("new conversation");
    let id = conversation["id"].as_str().expect("conversation id");

    let (status, detail) = oneshot_json(&reloaded, get(&format!("/api/conversations/{id}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["conversation"]["id"], id);
    let messages = detail["messages"].as_array().expect("messages");
    assert!(messages.iter().any(|message| {
        message["role"] == "user"
            && message["content"]
                .as_str()
                .is_some_and(|text| text.contains("Conversation Web"))
    }));
    assert!(
        messages
            .iter()
            .any(|message| message["role"] == "assistant")
    );
}

#[tokio::test]
async fn web_assertion_proposal_applies_after_confirmation() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let before = harness.application.stats().await.expect("stats").assertions;

    let mutation = serde_json::json!({
        "mutation": {
            "type": "create_assertion",
            "command": {
                "subject": {"kind": "person", "id": harness.root_id},
                "proposition": "Naissance attestée par l’acte fictif du test web.",
                "status": "documented",
                "source_ids": [],
                "author": null,
                "confidence": 90
            }
        },
        "rationale": "Assertion proposée depuis le navigateur."
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &mutation)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    assert_eq!(view["mutation"]["type"], "create_assertion");
    assert_eq!(
        harness.application.stats().await.expect("stats").assertions,
        before
    );

    let id = view["proposal"]["id"].as_str().expect("id");
    let (status, view) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        harness.application.stats().await.expect("stats").assertions,
        before + 1
    );
}

fn multipart_request(
    uri: &str,
    token: &str,
    file_name: &str,
    content_type: &str,
    bytes: &[u8],
) -> Request<Body> {
    let boundary = "genea-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::HOST, "127.0.0.1:7777")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header("x-genea-write", token)
        .body(Body::from(body))
        .expect("request")
}

#[tokio::test]
async fn web_media_upload_is_staged_then_applied_only_after_acceptance() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let before = harness.application.stats().await.expect("stats").media;

    let uri = format!(
        "/api/media/propose?target_kind=person&target_id={}&kind=document_scan&caption=Acte%20de%20test",
        harness.root_id
    );
    let mismatch = multipart_request(&uri, &token, "acte.pdf", "application/pdf", b"not a pdf");
    let (status, body) = oneshot_json(&app, mismatch).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        harness.application.stats().await.expect("stats").media,
        before
    );

    let valid = multipart_request(
        &uri,
        &token,
        "acte.pdf",
        "application/pdf",
        b"%PDF-1.4\n%test\n",
    );
    let (status, view) = oneshot_json(&app, valid).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    assert_eq!(view["mutation"]["type"], "create_media");
    assert_eq!(view["mutation"]["command"]["file_name"], "acte.pdf");
    assert_eq!(view["mutation"]["command"]["byte_size"], 15);
    assert_eq!(
        harness.application.stats().await.expect("stats").media,
        before
    );

    let id = view["proposal"]["id"].as_str().expect("proposal id");
    let (status, accepted) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(
        harness.application.stats().await.expect("stats").media,
        before + 1
    );
}

#[tokio::test]
async fn web_can_propose_person_update_and_unreferenced_delete() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let person = harness
        .application
        .create_person(
            genea_application::NewPerson::simple("Personne Web Éditable").expect("command"),
            &genea_application::Actor::user(),
        )
        .await
        .expect("create person");

    let update = serde_json::json!({
        "mutation": {
            "type": "update_person",
            "command": {
                "id": person.id,
                "expected_revision": person.revision,
                "changes": {
                    "names": [{"value": "Personne Web Corrigée", "kind": "birth", "is_primary": true}],
                    "sex": null,
                    "notes": "corrigée depuis le web"
                }
            }
        }
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &update)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let id = view["proposal"]["id"].as_str().expect("proposal id");
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let updated = harness
        .application
        .require_person(&person.id)
        .await
        .expect("updated person");
    assert_eq!(updated.display_name(), "Personne Web Corrigée");

    let delete = serde_json::json!({
        "mutation": {
            "type": "delete_person",
            "command": {
                "id": person.id,
                "expected_revision": updated.revision
            }
        }
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &delete)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let id = view["proposal"]["id"].as_str().expect("proposal id");
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        harness
            .application
            .get_person(&person.id)
            .await
            .expect("get person")
            .is_none()
    );
}

#[tokio::test]
async fn web_exposes_trash_and_restore_proposals() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let person_id = genea_domain::PersonId::new(&harness.root_id).expect("person id");
    let person = harness
        .application
        .require_person(&person_id)
        .await
        .expect("person");

    let archive = serde_json::json!({
        "mutation": {
            "type": "archive_entity",
            "command": {
                "kind": "person",
                "id": harness.root_id,
                "expected_revision": person.revision,
                "reason": "test de corbeille"
            }
        }
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &archive)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let proposal_id = view["proposal"]["id"].as_str().expect("proposal id");
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{proposal_id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, trash) = json_response(&harness, "/api/trash?limit=20").await;
    assert_eq!(status, StatusCode::OK);
    let entry = trash["items"]
        .as_array()
        .expect("trash items")
        .iter()
        .find(|entry| entry["id"] == harness.root_id)
        .expect("archived root")
        .clone();
    assert_eq!(entry["kind"], "person");
    assert_eq!(entry["archive_reason"], "test de corbeille");

    let restore = serde_json::json!({
        "mutation": {
            "type": "restore_entity",
            "command": {
                "kind": "person",
                "id": harness.root_id,
                "expected_revision": entry["revision"].as_u64().expect("revision")
            }
        }
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &restore)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let proposal_id = view["proposal"]["id"].as_str().expect("proposal id");
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{proposal_id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        harness
            .application
            .get_person(&person_id)
            .await
            .expect("person")
            .is_some()
    );
    let (status, trash) = json_response(&harness, "/api/trash?limit=20").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(trash["total"], 0);
}

#[tokio::test]
async fn web_accepts_relaxed_event_update_dates() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let export = harness.application.export().await.expect("export");
    let event = export.events.first().expect("event").clone();
    let mutation = serde_json::json!({
        "mutation": {
            "type": "update_event",
            "command": {
                "id": event.id,
                "expected_revision": event.revision,
                "changes": {
                    "kind": event.kind,
                    "date": "vers 1901",
                    "place": "Lyon",
                    "participants": event.participants,
                    "description": "corrigée depuis le web"
                }
            }
        }
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &mutation)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let proposal_id = view["proposal"]["id"].as_str().expect("proposal id");
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{proposal_id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let updated = harness
        .application
        .export()
        .await
        .expect("export")
        .events
        .into_iter()
        .find(|candidate| candidate.id == event.id)
        .expect("updated event");
    assert_eq!(
        updated.description.as_deref(),
        Some("corrigée depuis le web")
    );
    assert_eq!(
        updated.date.as_ref().map(ToString::to_string).as_deref(),
        Some("vers 1901")
    );
}

#[tokio::test]
async fn web_can_propose_and_apply_confirmed_purge() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let actor = genea_application::Actor::user();
    let person = harness
        .application
        .create_person(
            genea_application::NewPerson::simple("Personne Purge Web").expect("person command"),
            &actor,
        )
        .await
        .expect("create person");
    harness
        .application
        .archive_entity(
            genea_application::ArchiveEntity {
                kind: genea_domain::EntityKind::Person,
                id: person.id.to_string(),
                expected_revision: person.revision,
                reason: Some("test purge web".to_owned()),
            },
            &actor,
        )
        .await
        .expect("archive person");
    let archived = harness
        .application
        .export()
        .await
        .expect("export")
        .people
        .into_iter()
        .find(|candidate| candidate.id == person.id)
        .expect("archived person in full export");

    let mutation = serde_json::json!({
        "mutation": {
            "type": "purge_entity",
            "command": {
                "kind": "person",
                "id": person.id,
                "expected_revision": archived.revision,
                "confirmation": "PURGER"
            }
        }
    });
    let (status, view) = oneshot_json(&app, post("/api/proposals", Some(&token), &mutation)).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let proposal_id = view["proposal"]["id"].as_str().expect("proposal id");
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{proposal_id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "the confirmation stored in the payload must not authorise the purge"
    );
    assert!(
        harness
            .application
            .export()
            .await
            .expect("export")
            .people
            .iter()
            .any(|candidate| candidate.id == person.id),
        "an unconfirmed acceptance must leave the row in place"
    );
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{proposal_id}/accept"),
            Some(&token),
            &serde_json::json!({"confirmation": "PURGER"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        harness
            .application
            .export()
            .await
            .expect("export")
            .people
            .iter()
            .all(|candidate| candidate.id != person.id),
        "accepted purge must physically remove the row"
    );
}

#[tokio::test]
async fn update_without_explicit_fields_is_rejected_and_leaves_the_event_intact() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let export = harness.application.export().await.expect("export");
    let event = export
        .events
        .iter()
        .find(|event| event.place.is_some() && !event.participants.is_empty())
        .expect("event with place and participants")
        .clone();
    let pending_before = harness
        .application
        .list_proposals(Some(genea_storage_api::ProposalStatus::Pending))
        .await
        .expect("proposals")
        .len();

    for changes in [
        serde_json::json!({"kind": event.kind, "date": "1900"}),
        serde_json::json!({
            "kind": event.kind,
            "date": null,
            "participants": event.participants,
            "description": null
        }),
    ] {
        let mutation = serde_json::json!({
            "mutation": {
                "type": "update_event",
                "command": {
                    "id": event.id,
                    "expected_revision": event.revision,
                    "changes": changes
                }
            }
        });
        let (status, body) =
            oneshot_json(&app, post("/api/proposals", Some(&token), &mutation)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }

    assert_eq!(
        harness
            .application
            .list_proposals(Some(genea_storage_api::ProposalStatus::Pending))
            .await
            .expect("proposals")
            .len(),
        pending_before,
        "a rejected update must not leave a proposal behind"
    );
    let after = harness.application.export().await.expect("export");
    assert_eq!(
        after
            .events
            .iter()
            .find(|candidate| candidate.id == event.id),
        Some(&event)
    );
}

#[tokio::test]
async fn verified_media_types_are_served_inline() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let uri = format!(
        "/api/media/propose?target_kind=person&target_id={}&kind=document_scan",
        harness.root_id
    );
    let request = multipart_request(
        &uri,
        &token,
        "acte.pdf",
        "application/pdf",
        b"%PDF-1.4\n%test\n",
    );
    let (status, view) = oneshot_json(&app, request).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let id = view["proposal"]["id"].as_str().expect("proposal id");
    let (status, _) = oneshot_json(
        &app,
        post(
            &format!("/api/proposals/{id}/accept"),
            Some(&token),
            &serde_json::json!({}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let media = harness
        .application
        .export()
        .await
        .expect("export")
        .media
        .into_iter()
        .find(|media| media.media.file_name == "acte.pdf")
        .expect("uploaded media");
    let response = app
        .clone()
        .oneshot(get(&format!("/api/media/{}", media.media.id)))
        .await
        .expect("media response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).expect("type"),
        "application/pdf"
    );
    assert!(
        response
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("inline"))
    );
}

#[tokio::test]
async fn people_search_applies_the_requested_offset() {
    let harness = harness().await;
    let (status, first) = json_response(&harness, "/api/people?q=verdier&limit=2").await;
    assert_eq!(status, StatusCode::OK);
    let (status, second) = json_response(&harness, "/api/people?q=verdier&limit=2&offset=2").await;
    assert_eq!(status, StatusCode::OK);
    assert!(first["total"].as_u64().expect("total") > 2, "{first}");
    assert_eq!(second["offset"], 2);
    let ids = |page: &serde_json::Value| -> Vec<String> {
        page["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|item| item["id"].as_str().expect("id").to_owned())
            .collect()
    };
    assert!(!ids(&second).is_empty());
    assert!(
        ids(&second).iter().all(|id| !ids(&first).contains(id)),
        "the second page must not repeat the first"
    );
}

#[tokio::test]
async fn media_route_accepts_bodies_above_the_generic_write_limit() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    let uri = format!(
        "/api/media/propose?target_kind=person&target_id={}&kind=document_scan",
        harness.root_id
    );
    let mut pdf = b"%PDF-1.4\n".to_vec();
    pdf.resize(1024 * 1024, b' ');
    let request = multipart_request(&uri, &token, "grand.pdf", "application/pdf", &pdf);
    let (status, view) = oneshot_json(&app, request).await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
}

#[tokio::test]
async fn requests_without_a_token_do_not_exhaust_the_legitimate_quota() {
    let harness = harness().await;
    let app = router(Arc::clone(&harness.application));
    let token = write_token(&app).await;
    for _ in 0..121 {
        let _ = oneshot_json(
            &app,
            post("/api/proposals", None, &person_mutation("Sans jeton")),
        )
        .await;
    }
    let (status, body) = oneshot_json(
        &app,
        post(
            "/api/proposals",
            Some(&token),
            &person_mutation("Avec jeton"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn chat_with_an_unknown_conversation_is_a_404_not_a_stream() {
    let harness = harness().await;
    let app = chat_app(&harness);
    let token = write_token(&app).await;
    let (status, _, body) = oneshot_text(
        &app,
        post(
            "/api/chat",
            Some(&token),
            &serde_json::json!({"message": "bonjour", "conversation_id": "inconnue"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}
