//! HTTP-level tests for the loopback web interface. No network access is
//! required: the router is exercised in-process.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use genea_application::Application;
use genea_application::demo::seed_demo;
use genea_media_local::LocalMediaStore;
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

async fn harness() -> Harness {
    let directory = tempfile::tempdir().expect("temp directory");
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
        Some("text/plain")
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
