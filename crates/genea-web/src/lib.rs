//! Embedded, loopback-only visualisation, chat and proposal server.
//!
//! The web interface renders the same application state as the TUI and
//! receives change notifications over a WebSocket. Chat turns stream over
//! server-sent events; the model may only create proposals. Mutations are
//! confirmed by a person. Explicit file imports have their own preview and
//! confirmation in the workspace view. Every
//! writing request requires the per-process token served by `/api/write-token`;
//! every request (read or write) is checked for a loopback `Host` and, when
//! present, a loopback `Origin`. See ADR 0007 and ADR 0008.

#![forbid(unsafe_code)]

mod workspace;

pub use workspace::Workspace;

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream;
use genea_application::{
    Actor, Application, ApplicationError, NewEvent, NewRelationship, PersonSummary, ProposalView,
    ProposedMutation, StagedMedia, UpdateEvent, UpdateRelationship, sniff_media_type,
};
use genea_domain::{
    EntityKind, EventId, EventKind, EventParticipant, GenealogicalDate, MediaId, MediaKind,
    MediaTarget, PersonId, Place, RelationshipId, RelationshipKind, RelationshipParticipant,
};
use genea_orchestrator::{ChatOutcome, Orchestrator};
use genea_storage_api::{Page, PageRequest, PersonFilter, ProposalStatus, SearchHit, StoreStats};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};
use uuid::Uuid;

const INDEX_HTML: &str = include_str!("../static/index.html");
const APP_JS: &str = include_str!("../static/app.js");
const APP_CSS: &str = include_str!("../static/app.css");

/// Header carrying the write token on mutating requests.
const WRITE_TOKEN_HEADER: &str = "x-genea-write";

/// Browser payloads are small JSON mutations. Keeping a hard cap prevents a
/// local process or malicious page that obtained a token from memory-exhausting
/// the embedded server with an unbounded body.
const MAX_WRITE_BODY_BYTES: usize = 256 * 1024;
const MAX_MEDIA_BODY_BYTES: usize = 32 * 1024 * 1024;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const WRITE_RATE_LIMIT: u32 = 120;
const CHAT_RATE_LIMIT: u32 = 12;
const FILE_RATE_LIMIT: u32 = 20;
const MEDIA_RATE_LIMIT: u32 = 30;

#[derive(Debug, Error)]
pub enum WebError {
    #[error("the web server may only bind to a loopback address, not {0}")]
    NonLoopback(SocketAddr),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

type SharedApp = Arc<Application>;

/// Processor-wide state shared by all handlers.
struct WebState {
    application: SharedApp,
    workspace: Workspace,
    file_operation: Mutex<()>,
    /// Present when the embedder wired a model provider. The chat route then
    /// streams one conversation turn and records proposals, never mutations.
    orchestrator: Option<Arc<Orchestrator>>,
    /// Random token regenerated on every `router` call, i.e. every process.
    write_token: String,
    /// In-memory fixed-window counters. This is intentionally process-local:
    /// the server is single-user and loopback-only, so a small, dependency-free
    /// limiter is sufficient to stop accidental loops and token brute force.
    rate_limits: Mutex<HashMap<&'static str, RateWindow>>,
}

#[derive(Debug)]
struct RateWindow {
    started_at: Instant,
    count: u32,
}

/// Builds the HTTP router without a model provider. The assistant route
/// answers `503`; every other route is available.
pub fn router(application: SharedApp) -> Router {
    workspace_router(application, None, Workspace::Standard)
}

/// Builds the HTTP router with streaming chat backed by `orchestrator`.
pub fn router_with_chat(application: SharedApp, orchestrator: Arc<Orchestrator>) -> Router {
    workspace_router(application, Some(orchestrator), Workspace::Standard)
}

/// Builds the interface for a launcher workspace or its isolated demo.
pub fn workspace_router(
    application: SharedApp,
    orchestrator: Option<Arc<Orchestrator>>,
    workspace: Workspace,
) -> Router {
    let companion = matches!(workspace, Workspace::Companion { .. });
    let state = Arc::new(WebState {
        application,
        orchestrator,
        workspace,
        file_operation: Mutex::new(()),
        write_token: Uuid::new_v4().simple().to_string(),
        rate_limits: Mutex::new(HashMap::new()),
    });
    // Writing routes refuse requests without the per-process token before any
    // body is read, so no attacker-controlled payload is even parsed.
    let mut writes = Router::new().route(
        "/api/media/propose",
        post(propose_media).route_layer(DefaultBodyLimit::max(MAX_MEDIA_BODY_BYTES)),
    );
    if !companion {
        writes = writes
            .route("/api/proposals", post(create_proposal))
            .route("/api/proposals/{id}/accept", post(accept_proposal))
            .route("/api/proposals/{id}/reject", post(reject_proposal))
            .route("/api/chat", post(chat));
    }
    let writes = writes
        .layer(DefaultBodyLimit::max(MAX_WRITE_BODY_BYTES))
        .merge(workspace::file_routes())
        .layer(middleware::from_fn_with_state(state.clone(), write_guard));
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(script))
        .route("/app.css", get(stylesheet))
        .route("/api/health", get(health))
        .route("/api/stats", get(stats))
        .route("/api/people", get(people))
        .route("/api/people/{id}", get(person))
        .route("/api/people/{id}/tree", get(person_tree))
        .route("/api/timeline", get(timeline))
        .route("/api/sources", get(sources))
        .route("/api/proposals", get(proposals))
        .route("/api/trash", get(trash))
        .route("/api/conversations", get(conversations))
        .route("/api/conversations/{id}", get(conversation_detail))
        .route("/api/write-token", get(write_token))
        .route("/api/search", get(search))
        .route("/api/audit", get(audit))
        .route("/api/media/{id}", get(media))
        .route("/api/events", get(events))
        .route("/api/workspace", get(workspace::workspace_info))
        .merge(writes)
        .layer(middleware::from_fn(local_guard))
        .with_state(state)
}

/// Binds and serves until the process is stopped.
///
/// A non-loopback address is rejected before binding: exposing the server on
/// a LAN interface is not supported in this MVP and would bypass the host
/// protections below.
pub async fn serve(application: SharedApp, address: SocketAddr) -> Result<(), WebError> {
    serve_router(router(application), address).await
}

/// Like [`serve`], with streaming chat.
pub async fn serve_with_chat(
    application: SharedApp,
    orchestrator: Arc<Orchestrator>,
    address: SocketAddr,
) -> Result<(), WebError> {
    serve_router(router_with_chat(application, orchestrator), address).await
}

async fn serve_router(router: Router, address: SocketAddr) -> Result<(), WebError> {
    if !address.ip().is_loopback() {
        return Err(WebError::NonLoopback(address));
    }
    serve_listener(router, TcpListener::bind(address).await?).await
}

/// Serves a previously bound local listener so the launcher can open its URL.
pub async fn serve_listener(router: Router, listener: TcpListener) -> Result<(), WebError> {
    let local = listener.local_addr()?;
    if !local.ip().is_loopback() {
        return Err(WebError::NonLoopback(local));
    }
    info!(address = %local, "embedded web server listening on loopback");
    axum::serve(listener, router).await?;
    Ok(())
}

// -------------------------------------------------------------- middleware

fn is_loopback_authority(authority: &str) -> bool {
    let valid_port =
        |port: &str| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit());
    if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: exactly `[::1]` or `[::1]:<digits>`.
        let Some((host, tail)) = rest.split_once(']') else {
            return false;
        };
        return host == "::1"
            && (tail.is_empty() || tail.strip_prefix(':').is_some_and(valid_port));
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if valid_port(port) => host,
        Some(_) => return false,
        None => authority,
    };
    // Any literal of 127.0.0.0/8 is loopback, like the addresses `serve` binds.
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Returns the refusal message when a request does not come from this machine.
/// Both headers fail closed: a value that cannot be read is a refusal.
fn local_refusal(headers: &axum::http::HeaderMap) -> Option<&'static str> {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        warn!("rejected request without a readable Host header");
        return Some("en-tête Host manquant");
    };
    if !is_loopback_authority(host) {
        warn!(host, "rejected request with a non-loopback Host header");
        return Some("hôte non local refusé");
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let authority = origin.to_str().ok().and_then(|origin| {
            let (scheme, authority) = origin.split_once("://")?;
            (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
                .then_some(authority)
        });
        if !authority.is_some_and(is_loopback_authority) {
            warn!(
                ?origin,
                "rejected request with a non-loopback Origin header"
            );
            return Some("origine non locale refusée");
        }
    }
    None
}

async fn local_guard(request: Request, next: Next) -> Response {
    let mut response = match local_refusal(request.headers()) {
        Some(message) => forbidden(message),
        None => next.run(request).await,
    };
    // Refusals carry the same security headers as regular responses.
    let response_headers = response.headers_mut();
    response_headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    );
    response_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response_headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response_headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn forbidden(message: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({ "error": message }))).into_response()
}

// ---------------------------------------------------------------- handlers

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

async fn stylesheet() -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], APP_CSS).into_response()
}

async fn health(State(web): State<Arc<WebState>>) -> Result<Json<serde_json::Value>, ApiError> {
    let application = &web.application;
    let schema_version = application.repository().schema_version().await?;
    Ok(Json(json!({
        "status": "ok",
        "schema_version": schema_version,
    })))
}

async fn stats(State(web): State<Arc<WebState>>) -> Result<Json<StoreStats>, ApiError> {
    let application = &web.application;
    Ok(Json(application.stats().await?))
}

#[derive(Debug, Deserialize)]
struct PeopleQuery {
    q: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Debug, Serialize)]
struct PeopleResponse {
    items: Vec<PersonSummary>,
    total: u64,
    limit: u32,
    offset: u32,
}

async fn people(
    State(web): State<Arc<WebState>>,
    Query(query): Query<PeopleQuery>,
) -> Result<Json<PeopleResponse>, ApiError> {
    let application = &web.application;
    let request = PageRequest::new(query.limit.unwrap_or(100), query.offset.unwrap_or(0));
    let page = match query.q.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => application.search_people_page(text, request).await?,
        _ => {
            application
                .list_people(&PersonFilter::default(), request)
                .await?
        }
    };
    let items = page.items.iter().map(PersonSummary::from_person).collect();
    Ok(Json(PeopleResponse {
        items,
        total: page.total,
        limit: page.limit,
        offset: page.offset,
    }))
}

async fn person(
    State(web): State<Arc<WebState>>,
    Path(id): Path<String>,
) -> Result<Json<genea_application::PersonDetail>, ApiError> {
    let application = &web.application;
    let id = PersonId::new(&id).map_err(|e| ApiError::invalid_id(&e))?;
    Ok(Json(application.person_detail(&id).await?))
}

#[derive(Debug, Deserialize)]
struct TreeQuery {
    depth: Option<u32>,
}

async fn person_tree(
    State(web): State<Arc<WebState>>,
    Path(id): Path<String>,
    Query(query): Query<TreeQuery>,
) -> Result<Json<genea_application::TreeView>, ApiError> {
    let application = &web.application;
    let id = PersonId::new(&id).map_err(|e| ApiError::invalid_id(&e))?;
    Ok(Json(application.tree(&id, query.depth.unwrap_or(3)).await?))
}

#[derive(Debug, Deserialize)]
struct TimelineQuery {
    person: Option<String>,
    limit: Option<u32>,
}

async fn timeline(
    State(web): State<Arc<WebState>>,
    Query(query): Query<TimelineQuery>,
) -> Result<Json<genea_application::TimelineView>, ApiError> {
    let application = &web.application;
    let person = query
        .person
        .as_deref()
        .map(PersonId::new)
        .transpose()
        .map_err(|e| ApiError::invalid_id(&e))?;
    Ok(Json(
        application
            .timeline(person.as_ref(), query.limit.unwrap_or(300))
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
struct PageQuery {
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn sources(
    State(web): State<Arc<WebState>>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<genea_domain::Source>>, ApiError> {
    let application = &web.application;
    let page = PageRequest::new(query.limit.unwrap_or(200), query.offset.unwrap_or(0));
    Ok(Json(application.repository().list_sources(page).await?))
}

async fn trash(
    State(web): State<Arc<WebState>>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<genea_storage_api::ArchivedEntity>>, ApiError> {
    let application = &web.application;
    let page = PageRequest::new(
        query.limit.unwrap_or(200).clamp(1, 500),
        query.offset.unwrap_or(0),
    );
    Ok(Json(application.list_archived(page).await?))
}

#[derive(Debug, Deserialize)]
struct ProposalQuery {
    status: Option<String>,
}

async fn proposals(
    State(web): State<Arc<WebState>>,
    Query(query): Query<ProposalQuery>,
) -> Result<Json<Vec<genea_application::ProposalView>>, ApiError> {
    let application = &web.application;
    let status = query
        .status
        .as_deref()
        .map(ProposalStatus::from_code)
        .transpose()
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(application.list_proposals(status).await?))
}

async fn conversations(
    State(web): State<Arc<WebState>>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<genea_storage_api::Conversation>>, ApiError> {
    let application = &web.application;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let request = PageRequest::new(limit, query.offset.unwrap_or(0));
    Ok(Json(application.list_conversations_page(request).await?))
}

#[derive(Debug, Serialize)]
struct ConversationDetail {
    conversation: genea_storage_api::Conversation,
    messages: Vec<genea_storage_api::Message>,
}

async fn conversation_detail(
    State(web): State<Arc<WebState>>,
    Path(id): Path<String>,
) -> Result<Json<ConversationDetail>, ApiError> {
    let application = &web.application;
    let conversation = application
        .get_conversation(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("conversation", &id))?;
    let messages = application.conversation_messages(&id).await?;
    Ok(Json(ConversationDetail {
        conversation,
        messages,
    }))
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    q: Option<String>,
    limit: Option<u32>,
}

async fn search(
    State(web): State<Arc<WebState>>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Page<SearchHit>>, ApiError> {
    let application = &web.application;
    let text = query.q.unwrap_or_default();
    let limit = query.limit.unwrap_or(50);
    Ok(Json(
        application
            .search(&text, Vec::<EntityKind>::new(), PageRequest::first(limit))
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
struct AuditQuery {
    limit: Option<u32>,
}

async fn audit(
    State(web): State<Arc<WebState>>,
    Query(query): Query<AuditQuery>,
) -> Result<Json<Vec<genea_storage_api::AuditRecord>>, ApiError> {
    let application = &web.application;
    Ok(Json(
        application
            .repository()
            .recent_audit(query.limit.unwrap_or(50).clamp(1, 500))
            .await?,
    ))
}

async fn media(
    State(web): State<Arc<WebState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let application = &web.application;
    let id = MediaId::new(&id).map_err(|e| ApiError::invalid_id(&e))?;
    let media = application
        .repository()
        .get_media(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("média", id.as_str()))?;
    let bytes = application.media_store().get(&media.storage_key).await?;
    // Only a type on the display allowlist, and confirmed by the bytes
    // themselves, is rendered in the application origin. Everything else is a
    // download of opaque bytes, whatever the stored metadata claims.
    let inline = sniff_media_type(&bytes).filter(|sniffed| *sniffed == media.mime_type);
    let (content_type, disposition) = match inline {
        Some(sniffed) => (HeaderValue::from_static(sniffed), "inline"),
        None => (
            HeaderValue::from_static("application/octet-stream"),
            "attachment",
        ),
    };
    let mut response = Response::new(bytes.into());
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type);
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "{disposition}; filename=\"{}\"",
            media.file_name.replace(['"', '\\', '\r', '\n'], "_")
        ))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
    );
    Ok(response)
}

async fn events(
    State(web): State<Arc<WebState>>,
    upgrade: axum::extract::WebSocketUpgrade,
) -> Response {
    let application = web.application.clone();
    upgrade.on_upgrade(move |socket| push_events(socket, application))
}

async fn push_events(mut socket: axum::extract::ws::WebSocket, application: SharedApp) {
    use axum::extract::ws::Message;

    debug!("web UI subscribed to change notifications");
    let mut receiver = application.ui().subscribe();
    loop {
        tokio::select! {
            notification = receiver.recv() => {
                match notification {
                    Ok(event) => {
                        let Ok(text) = serde_json::to_string(&event) else { continue };
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        let text = json!({
                            "type": "lagged",
                            "skipped": skipped,
                        })
                        .to_string();
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    // The interface is read-only: textual commands are ignored.
                    Some(Ok(_)) => {}
                }
            }
        }
    }
    debug!("web UI change-notification stream closed");
}

// ------------------------------------------------------------------- chat

#[derive(Debug, Deserialize)]
struct ChatRequest {
    message: String,
    #[serde(default)]
    conversation_id: Option<String>,
}

/// A server-sent event payload. Deltas arrive while the provider streams, then
/// exactly one terminal event closes the turn.
enum ChatEvent {
    Delta(String),
    Done(ChatOutcome),
    Error(String),
}

impl ChatEvent {
    fn into_sse(self) -> Event {
        match self {
            Self::Delta(text) => Event::default()
                .event("delta")
                .data(json!({ "text": text }).to_string()),
            Self::Done(outcome) => Event::default()
                .event("done")
                .data(serde_json::to_string(&outcome).unwrap_or_else(|_| "{}".to_owned())),
            Self::Error(message) => Event::default()
                .event("error")
                .data(json!({ "error": message }).to_string()),
        }
    }
}

/// Streams one assistant turn. The request is token-guarded like every other
/// write; the model may only create proposals, never mutate the store.
async fn chat(
    State(web): State<Arc<WebState>>,
    Json(request): Json<ChatRequest>,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let orchestrator = web
        .orchestrator
        .clone()
        .ok_or_else(|| ApiError::unavailable("assistant non configuré"))?;
    if request.message.trim().is_empty() {
        return Err(ApiError::bad_request("le message ne doit pas être vide"));
    }
    // Checked before the stream opens, so an unknown conversation is a 404
    // and not an `error` event inside a 200 response.
    if let Some(id) = request.conversation_id.as_deref()
        && web.application.get_conversation(id).await?.is_none()
    {
        return Err(ApiError::not_found("conversation", id));
    }

    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<ChatEvent>();
    let message = request.message;
    let conversation_id = request.conversation_id;
    let task = tokio::spawn(async move {
        let delta_sender = sender.clone();
        let outcome = orchestrator
            .chat_streaming(conversation_id.as_deref(), &message, &|delta: &str| {
                let _ = delta_sender.send(ChatEvent::Delta(delta.to_owned()));
            })
            .await;
        let terminal = match outcome {
            Ok(outcome) => ChatEvent::Done(outcome),
            Err(error) => ChatEvent::Error(error.to_string()),
        };
        let _ = sender.send(terminal);
    });

    // The turn lives exactly as long as the response: when the client goes
    // away the stream is dropped, and the guard aborts the model turn instead
    // of letting it run tool rounds nobody will read.
    let guard = AbortOnDrop(task.abort_handle());
    let events = stream::unfold(
        (receiver, guard, false),
        |(mut receiver, guard, finished)| async move {
            if finished {
                return None;
            }
            let event = receiver.recv().await.unwrap_or_else(|| {
                // The task ended (panic) without a terminal event.
                ChatEvent::Error("le tour de conversation s'est interrompu".to_owned())
            });
            let terminal = !matches!(event, ChatEvent::Delta(_));
            Some((
                Ok::<_, Infallible>(event.into_sse()),
                (receiver, guard, terminal),
            ))
        },
    );
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// ------------------------------------------------------------------ media

#[derive(Debug, Deserialize)]
struct MediaProposalQuery {
    target_kind: String,
    target_id: String,
    kind: Option<String>,
    caption: Option<String>,
}

fn media_kind_from_query(value: Option<&str>) -> Result<MediaKind, ApiError> {
    MediaKind::from_code(value.unwrap_or("photograph"))
        .map_err(|error| ApiError::bad_request(error.user_message()))
}

async fn ensure_media_target_exists(web: &WebState, target: &MediaTarget) -> Result<(), ApiError> {
    let repository = web.application.repository();
    let exists = match target {
        MediaTarget::Person(id) => repository
            .get_person(id)
            .await?
            .is_some_and(|person| person.archived_at.is_none()),
        MediaTarget::Event(id) => repository
            .get_event(id)
            .await?
            .is_some_and(|event| event.archived_at.is_none()),
        MediaTarget::Source(id) => repository
            .get_source(id)
            .await?
            .is_some_and(|source| source.archived_at.is_none()),
        MediaTarget::Assertion(id) => repository
            .get_assertion(id)
            .await?
            .is_some_and(|assertion| assertion.archived_at.is_none()),
    };
    if exists {
        Ok(())
    } else {
        Err(ApiError::not_found(target.kind(), target.id()))
    }
}

/// Uploads media bytes into the content-addressed staging area and creates a
/// pending proposal. The genealogical database is not modified at upload time;
/// accepting the proposal records metadata and links, while rejecting it leaves
/// only an unreferenced blob that can later be garbage-collected.
async fn propose_media(
    State(web): State<Arc<WebState>>,
    Query(query): Query<MediaProposalQuery>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<ProposalView>), ApiError> {
    let target = MediaTarget::from_parts(&query.target_kind, &query.target_id)
        .map_err(|error| ApiError::bad_request(error.user_message()))?;
    ensure_media_target_exists(&web, &target).await?;
    let kind = media_kind_from_query(query.kind.as_deref())?;
    let caption = query
        .caption
        .map(|caption| caption.trim().to_owned())
        .filter(|caption| !caption.is_empty());

    let mut file_name = None;
    let mut mime_type = None;
    let mut bytes = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| ApiError::bad_request(error.to_string()))?
    {
        if field.name() != Some("file") {
            continue;
        }
        file_name = field.file_name().map(str::to_owned);
        mime_type = field.content_type().map(str::to_owned);
        bytes = Some(Vec::from(
            field
                .bytes()
                .await
                .map_err(|error| ApiError::bad_request(error.to_string()))?,
        ));
        break;
    }
    let file_name = file_name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| ApiError::bad_request("nom de fichier manquant"))?;
    let mime_type = mime_type
        .ok_or_else(|| ApiError::bad_request("type MIME du média manquant"))?
        .to_ascii_lowercase();
    let bytes = bytes.ok_or_else(|| ApiError::bad_request("fichier média manquant"))?;
    if bytes.is_empty() {
        return Err(ApiError::bad_request("le fichier média est vide"));
    }
    if bytes.len() > MAX_MEDIA_BODY_BYTES {
        return Err(ApiError::bad_request(
            "le fichier média dépasse la limite de 32 Mio",
        ));
    }
    let sniffed = sniff_media_type(&bytes).ok_or_else(|| {
        ApiError::bad_request("type de média non pris en charge ou contenu illisible")
    })?;
    if sniffed != mime_type {
        return Err(ApiError::bad_request(format!(
            "le contenu du fichier ({sniffed}) ne correspond pas au type déclaré ({mime_type})"
        )));
    }

    let stored = web
        .application
        .media_store()
        .put(genea_storage_api::PutMedia {
            file_name: file_name.clone(),
            mime_type: mime_type.clone(),
            bytes,
        })
        .await?;
    let staged_key = stored.key.clone();
    let mutation = ProposedMutation::CreateMedia(StagedMedia {
        kind,
        file_name,
        mime_type,
        storage_key: stored.key,
        content_hash: stored.content_hash,
        byte_size: stored.byte_size,
        caption,
        targets: vec![target],
    });
    let proposal = web
        .application
        .propose(
            mutation,
            None,
            "Média téléversé depuis l’interface web locale ; validation humaine requise.",
            &Actor::new("web:browser"),
        )
        .await;
    let proposal = match proposal {
        Ok(proposal) => proposal,
        Err(error) => {
            // No proposal owns the bytes just written: do not leave them.
            web.application.discard_staged_blob(&staged_key).await;
            return Err(error.into());
        }
    };
    let view = web
        .application
        .proposal(&proposal.id)
        .await?
        .ok_or_else(|| ApiError::not_found("proposition", &proposal.id))?;
    Ok((StatusCode::CREATED, Json(view)))
}

// ------------------------------------------------------------------ writes

/// Constant-time comparison; the token is local, but cheap to do right.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
        && !left.is_empty()
}

/// Serves the per-process write token. The same-origin policy prevents other
/// origins from reading it; `local_guard` refuses non-loopback requests.
async fn write_token(State(web): State<Arc<WebState>>) -> Json<serde_json::Value> {
    Json(json!({ "token": web.write_token }))
}

async fn write_guard(
    axum::extract::State(web): axum::extract::State<Arc<WebState>>,
    request: Request,
    next: Next,
) -> Response {
    // Requests without a valid token have their own bucket: they are still
    // throttled (token guessing), but cannot exhaust the quota of the
    // legitimate page.
    let authorised = token_is_valid(request.headers(), &web);
    let (key, limit) = if authorised {
        rate_bucket(request.uri().path())
    } else {
        ("unauthorised", WRITE_RATE_LIMIT)
    };
    if let Some(response) = enforce_rate_limit(&web, key, limit).await {
        return response;
    }
    if authorised {
        next.run(request).await
    } else {
        warn!("rejected write request without a valid write token");
        forbidden("jeton d'écriture manquant ou invalide")
    }
}

/// One bucket per family of routes, with a lower quota for the expensive ones.
fn rate_bucket(path: &str) -> (&'static str, u32) {
    if path == "/api/chat" {
        ("chat", CHAT_RATE_LIMIT)
    } else if path.starts_with("/api/files/") {
        ("files", FILE_RATE_LIMIT)
    } else if path == "/api/media/propose" {
        ("media", MEDIA_RATE_LIMIT)
    } else {
        ("writes", WRITE_RATE_LIMIT)
    }
}

async fn enforce_rate_limit(web: &WebState, key: &'static str, limit: u32) -> Option<Response> {
    let now = Instant::now();
    let mut limits = web.rate_limits.lock().await;
    let window = limits.entry(key).or_insert_with(|| RateWindow {
        started_at: now,
        count: 0,
    });
    if now.duration_since(window.started_at) >= RATE_LIMIT_WINDOW {
        window.started_at = now;
        window.count = 0;
    }
    if window.count >= limit {
        warn!(
            key,
            limit, "rejected write request over the local rate limit"
        );
        return Some(
            (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": "trop de requêtes ; réessayez dans une minute",
                    "status": StatusCode::TOO_MANY_REQUESTS.as_u16(),
                })),
            )
                .into_response(),
        );
    }
    window.count += 1;
    None
}

fn token_is_valid(headers: &HeaderMap, web: &WebState) -> bool {
    headers
        .get(WRITE_TOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .is_some_and(|token| constant_time_eq(token.as_bytes(), web.write_token.as_bytes()))
}

#[derive(Debug, Deserialize)]
struct ProposalRequest {
    /// Either a domain `ProposedMutation` or a browser form mutation whose
    /// dates are still human-entered strings.
    mutation: Value,
    #[serde(default)]
    rationale: Option<String>,
}

/// Records a proposal from the browser. Nothing is applied; a human must
/// confirm (accept) before the mutation reaches the store.
async fn create_proposal(
    State(web): State<Arc<WebState>>,
    Json(request): Json<ProposalRequest>,
) -> Result<(StatusCode, Json<ProposalView>), ApiError> {
    let mutation = parse_proposal_mutation(request.mutation)?;
    let proposer = Actor::new("web:browser");
    let rationale = request
        .rationale
        .filter(|rationale| !rationale.trim().is_empty())
        .unwrap_or_else(|| "Proposition créée depuis l'interface web locale.".to_owned());
    let proposal = web
        .application
        .propose(mutation, None, rationale, &proposer)
        .await?;
    let view = web
        .application
        .proposal(&proposal.id)
        .await?
        .ok_or_else(|| ApiError::not_found("proposition", &proposal.id))?;
    Ok((StatusCode::CREATED, Json(view)))
}

/// Browser forms send dates as free text (`vers 1900`, `entre 1900 et 1910`,
/// …). The domain parser is the single source of truth, so the web layer only
/// accepts this relaxed shape as a fallback when the strict mutation fails.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", content = "command", rename_all = "snake_case")]
enum WebMutation {
    CreateRelationship(WebRelationship),
    CreateEvent(WebEvent),
    UpdateRelationship(WebUpdateRelationship),
    UpdateEvent(WebUpdateEvent),
}

#[derive(Debug, Deserialize)]
struct WebUpdateRelationship {
    id: RelationshipId,
    expected_revision: u64,
    changes: WebRelationship,
}

#[derive(Debug, Deserialize)]
struct WebUpdateEvent {
    id: EventId,
    expected_revision: u64,
    changes: WebEvent,
}

#[derive(Debug, Deserialize)]
struct WebRelationship {
    kind: RelationshipKind,
    participants: Vec<RelationshipParticipant>,
    #[serde(default)]
    start_date: Option<String>,
    #[serde(default)]
    end_date: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebEvent {
    kind: EventKind,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    participants: Vec<EventParticipant>,
    #[serde(default)]
    description: Option<String>,
}

impl WebMutation {
    fn into_domain(self) -> Result<ProposedMutation, genea_domain::DomainError> {
        Ok(match self {
            Self::CreateRelationship(command) => {
                ProposedMutation::CreateRelationship(NewRelationship {
                    kind: command.kind,
                    participants: command.participants,
                    start_date: parse_web_date(command.start_date.as_deref())?,
                    end_date: parse_web_date(command.end_date.as_deref())?,
                    notes: normalize_web_text(command.notes),
                })
            }
            Self::CreateEvent(command) => ProposedMutation::CreateEvent(NewEvent {
                kind: command.kind,
                date: parse_web_date(command.date.as_deref())?,
                place: command
                    .place
                    .as_deref()
                    .map(str::trim)
                    .filter(|place| !place.is_empty())
                    .map(Place::new)
                    .transpose()?,
                participants: command.participants,
                description: normalize_web_text(command.description),
            }),
            Self::UpdateRelationship(command) => {
                ProposedMutation::UpdateRelationship(UpdateRelationship {
                    id: command.id,
                    expected_revision: command.expected_revision,
                    changes: NewRelationship {
                        kind: command.changes.kind,
                        participants: command.changes.participants,
                        start_date: parse_web_date(command.changes.start_date.as_deref())?,
                        end_date: parse_web_date(command.changes.end_date.as_deref())?,
                        notes: normalize_web_text(command.changes.notes),
                    },
                })
            }
            Self::UpdateEvent(command) => ProposedMutation::UpdateEvent(UpdateEvent {
                id: command.id,
                expected_revision: command.expected_revision,
                changes: NewEvent {
                    kind: command.changes.kind,
                    date: parse_web_date(command.changes.date.as_deref())?,
                    place: command
                        .changes
                        .place
                        .as_deref()
                        .map(str::trim)
                        .filter(|place| !place.is_empty())
                        .map(Place::new)
                        .transpose()?,
                    participants: command.changes.participants,
                    description: normalize_web_text(command.changes.description),
                },
            }),
        })
    }
}

/// An update replaces every listed field of the stored row. A field left out
/// of the request would therefore erase existing data, so each one must be
/// present, `null` being the explicit way to clear it.
fn require_explicit_update_fields(value: &Value) -> Result<(), ApiError> {
    let fields: &[&str] = match value.get("type").and_then(Value::as_str) {
        Some("update_event") => &["date", "place", "participants", "description"],
        Some("update_relationship") => &["participants", "start_date", "end_date", "notes"],
        _ => return Ok(()),
    };
    let changes = value
        .pointer("/command/changes")
        .and_then(Value::as_object)
        .ok_or_else(|| ApiError::bad_request("mutation invalide : champ `changes` manquant"))?;
    match fields.iter().find(|field| !changes.contains_key(**field)) {
        Some(missing) => Err(ApiError::bad_request(format!(
            "mutation invalide : le champ `{missing}` doit être fourni explicitement \
             (null pour l'effacer), sinon la modification supprimerait la valeur existante"
        ))),
        None => Ok(()),
    }
}

fn parse_proposal_mutation(value: Value) -> Result<ProposedMutation, ApiError> {
    require_explicit_update_fields(&value)?;
    let relaxed_shape = matches!(
        value.get("type").and_then(Value::as_str),
        Some("create_relationship" | "create_event" | "update_relationship" | "update_event")
    );
    match serde_json::from_value::<ProposedMutation>(value.clone()) {
        Ok(mutation) => Ok(mutation),
        Err(strict_error) => match serde_json::from_value::<WebMutation>(value) {
            Ok(mutation) => mutation
                .into_domain()
                .map_err(|error| ApiError::bad_request(error.user_message())),
            Err(web_error) => {
                // Report the error of the shape the client actually used.
                let error = if relaxed_shape {
                    web_error
                } else {
                    strict_error
                };
                Err(ApiError::bad_request(format!(
                    "mutation invalide : {error}"
                )))
            }
        },
    }
}

fn parse_web_date(
    value: Option<&str>,
) -> Result<Option<GenealogicalDate>, genea_domain::DomainError> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(GenealogicalDate::parse)
        .transpose()
}

fn normalize_web_text(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

async fn accept_proposal(
    State(web): State<Arc<WebState>>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<ProposalView>, ApiError> {
    #[derive(Default, Deserialize)]
    struct Decision {
        #[serde(default)]
        confirmation: Option<String>,
    }
    let decision: Decision = if body.is_empty() {
        Decision::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|error| ApiError::bad_request(format!("décision invalide : {error}")))?
    };
    web.application
        .accept_proposal_confirmed(&id, &Actor::user(), decision.confirmation.as_deref())
        .await?;
    let view = web
        .application
        .proposal(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("proposition", &id))?;
    Ok(Json(view))
}

async fn reject_proposal(
    State(web): State<Arc<WebState>>,
    Path(id): Path<String>,
) -> Result<Json<ProposalView>, ApiError> {
    web.application.reject_proposal(&id, &Actor::user()).await?;
    let view = web
        .application
        .proposal(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("proposition", &id))?;
    Ok(Json(view))
}

// ------------------------------------------------------------------ errors

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn invalid_id(error: &genea_domain::DomainError) -> Self {
        Self::bad_request(error.user_message())
    }

    fn not_found(kind: &str, id: &str) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: format!("{kind} introuvable : {id}"),
        }
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: message.into(),
        }
    }
}

impl From<ApplicationError> for ApiError {
    fn from(error: ApplicationError) -> Self {
        let status = match &error {
            ApplicationError::NotFound { .. } => StatusCode::NOT_FOUND,
            ApplicationError::Storage(genea_storage_api::StorageError::NotFound { .. }) => {
                StatusCode::NOT_FOUND
            }
            ApplicationError::InvalidInput(_)
            | ApplicationError::Domain(_)
            | ApplicationError::Serialization(_) => StatusCode::BAD_REQUEST,
            ApplicationError::Conflict(_) | ApplicationError::ProposalNotPending(_) => {
                StatusCode::CONFLICT
            }
            ApplicationError::Storage(_) | ApplicationError::Io(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        Self {
            status,
            message: error.user_message(),
        }
    }
}

impl From<genea_storage_api::StorageError> for ApiError {
    fn from(error: genea_storage_api::StorageError) -> Self {
        Self::from(ApplicationError::from(error))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": self.message,
                "status": self.status.as_u16(),
            })),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_authorities_are_accepted() {
        for host in [
            "127.0.0.1",
            "127.0.0.1:7777",
            "localhost",
            "localhost:8080",
            "[::1]",
            "[::1]:7777",
            "LOCALHOST:1234",
            "127.0.0.2:7777",
        ] {
            assert!(is_loopback_authority(host), "{host} should be accepted");
        }
    }

    #[test]
    fn remote_authorities_are_rejected() {
        for host in [
            "example.com",
            "example.com:80",
            "192.168.1.10:7777",
            "127.0.0.1.evil.com",
            "localhost.evil.com",
            "[2001:db8::1]:7777",
            "::1",
            "",
            "[::1]:7777@evil.com",
            "[::1]:abc",
            "[::1]:",
            "[::1]:7777:extra",
            "localhost:",
            "localhost:80a",
            "127.0.0.1:7777 ",
            "128.0.0.1",
        ] {
            assert!(!is_loopback_authority(host), "{host} should be rejected");
        }
    }
}
