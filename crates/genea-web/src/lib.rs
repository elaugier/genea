//! Embedded, loopback-only visualisation server.
//!
//! The MVP web interface is deliberately read-only: it renders the same
//! application state as the TUI and receives change notifications over a
//! WebSocket. Mutations happen through the TUI, the CLI or confirmed
//! proposals. Every request is checked for a loopback `Host` (and, when
//! present, `Origin`) so that a local server cannot be reached by a public
//! DNS name or embedded from a remote page.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use genea_application::{Application, ApplicationError, PersonSummary};
use genea_domain::{EntityKind, MediaId, PersonId};
use genea_storage_api::{Page, PageRequest, PersonFilter, ProposalStatus, SearchHit, StoreStats};
use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;
use tokio::net::TcpListener;
use tracing::{debug, info, warn};

const INDEX_HTML: &str = include_str!("../static/index.html");
const APP_JS: &str = include_str!("../static/app.js");
const APP_CSS: &str = include_str!("../static/app.css");

#[derive(Debug, Error)]
pub enum WebError {
    #[error("the web server may only bind to a loopback address, not {0}")]
    NonLoopback(SocketAddr),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

type SharedApp = Arc<Application>;

/// Builds the HTTP router. Exposed separately so tests and embedders can serve
/// it with their own listener while keeping the security middleware.
pub fn router(application: SharedApp) -> Router {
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
        .route("/api/search", get(search))
        .route("/api/audit", get(audit))
        .route("/api/media/{id}", get(media))
        .route("/api/events", get(events))
        .layer(middleware::from_fn(local_guard))
        .with_state(application)
}

/// Binds and serves until the process is stopped.
///
/// A non-loopback address is rejected before binding: exposing the server on
/// a LAN interface is not supported in this MVP and would bypass the host
/// protections below.
pub async fn serve(application: SharedApp, address: SocketAddr) -> Result<(), WebError> {
    if !address.ip().is_loopback() {
        return Err(WebError::NonLoopback(address));
    }
    let listener = TcpListener::bind(address).await?;
    let local = listener.local_addr()?;
    info!(address = %local, "embedded web server listening on loopback");
    axum::serve(listener, router(application)).await?;
    Ok(())
}

// -------------------------------------------------------------- middleware

fn is_loopback_authority(authority: &str) -> bool {
    let authority = authority.trim();
    let host = if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal, optionally followed by :port.
        let Some((host, tail)) = rest.split_once(']') else {
            return false;
        };
        if !tail.is_empty() && !tail.starts_with(':') {
            return false;
        }
        format!("[{host}]")
    } else {
        authority
            .rsplit_once(':')
            .map_or(authority, |(host, port)| {
                if port.chars().all(|character| character.is_ascii_digit()) {
                    host
                } else {
                    authority
                }
            })
            .to_owned()
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "[::1]"
    )
}

async fn local_guard(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        warn!("rejected request without a Host header");
        return forbidden("en-tête Host manquant");
    };
    if !is_loopback_authority(host) {
        warn!(host, "rejected request with a non-loopback Host header");
        return forbidden("hôte non local refusé");
    }
    if let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    {
        let authority = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"));
        match authority {
            Some(authority) if is_loopback_authority(authority) => {}
            _ => {
                warn!(origin, "rejected request with a non-loopback Origin header");
                return forbidden("origine non locale refusée");
            }
        }
    }

    let mut response = next.run(request).await;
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

async fn health(State(application): State<SharedApp>) -> Result<Json<serde_json::Value>, ApiError> {
    let schema_version = application.repository().schema_version().await?;
    Ok(Json(json!({
        "status": "ok",
        "schema_version": schema_version,
    })))
}

async fn stats(State(application): State<SharedApp>) -> Result<Json<StoreStats>, ApiError> {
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
    State(application): State<SharedApp>,
    Query(query): Query<PeopleQuery>,
) -> Result<Json<PeopleResponse>, ApiError> {
    let request = PageRequest::new(query.limit.unwrap_or(100), query.offset.unwrap_or(0));
    let page = match query.q.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => {
            let mut page = application.search_people(text, request.limit).await?;
            page.offset = request.offset;
            page
        }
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
    State(application): State<SharedApp>,
    Path(id): Path<String>,
) -> Result<Json<genea_application::PersonDetail>, ApiError> {
    let id = PersonId::new(&id).map_err(|e| ApiError::invalid_id(&e))?;
    Ok(Json(application.person_detail(&id).await?))
}

#[derive(Debug, Deserialize)]
struct TreeQuery {
    depth: Option<u32>,
}

async fn person_tree(
    State(application): State<SharedApp>,
    Path(id): Path<String>,
    Query(query): Query<TreeQuery>,
) -> Result<Json<genea_application::TreeView>, ApiError> {
    let id = PersonId::new(&id).map_err(|e| ApiError::invalid_id(&e))?;
    Ok(Json(application.tree(&id, query.depth.unwrap_or(3)).await?))
}

#[derive(Debug, Deserialize)]
struct TimelineQuery {
    person: Option<String>,
    limit: Option<u32>,
}

async fn timeline(
    State(application): State<SharedApp>,
    Query(query): Query<TimelineQuery>,
) -> Result<Json<genea_application::TimelineView>, ApiError> {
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
    State(application): State<SharedApp>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<genea_domain::Source>>, ApiError> {
    let page = PageRequest::new(query.limit.unwrap_or(200), query.offset.unwrap_or(0));
    Ok(Json(application.repository().list_sources(page).await?))
}

#[derive(Debug, Deserialize)]
struct ProposalQuery {
    status: Option<String>,
}

async fn proposals(
    State(application): State<SharedApp>,
    Query(query): Query<ProposalQuery>,
) -> Result<Json<Vec<genea_application::ProposalView>>, ApiError> {
    let status = query
        .status
        .as_deref()
        .map(ProposalStatus::from_code)
        .transpose()
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    Ok(Json(application.list_proposals(status).await?))
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    q: Option<String>,
    limit: Option<u32>,
}

async fn search(
    State(application): State<SharedApp>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Page<SearchHit>>, ApiError> {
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
    State(application): State<SharedApp>,
    Query(query): Query<AuditQuery>,
) -> Result<Json<Vec<genea_storage_api::AuditRecord>>, ApiError> {
    Ok(Json(
        application
            .repository()
            .recent_audit(query.limit.unwrap_or(50).clamp(1, 500))
            .await?,
    ))
}

async fn media(
    State(application): State<SharedApp>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id = MediaId::new(&id).map_err(|e| ApiError::invalid_id(&e))?;
    let media = application
        .repository()
        .get_media(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("média", id.as_str()))?;
    let bytes = application.media_store().get(&media.storage_key).await?;
    let content_type = HeaderValue::from_str(&media.mime_type)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let mut response = Response::new(bytes.into());
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type);
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "inline; filename=\"{}\"",
            media.file_name.replace(['"', '\\', '\r', '\n'], "_")
        ))
        .unwrap_or_else(|_| HeaderValue::from_static("inline")),
    );
    Ok(response)
}

async fn events(
    State(application): State<SharedApp>,
    upgrade: axum::extract::WebSocketUpgrade,
) -> Response {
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
        ] {
            assert!(!is_loopback_authority(host), "{host} should be rejected");
        }
    }
}
