use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use genea_application::gedcom::MAX_GEDCOM_BYTES;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ApiError, WebState};

const MAX_BACKUP_BYTES: usize = 128 * 1024 * 1024;

/// Navigation offered by the launcher between its two independent servers.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Workspace {
    Standard,
    Companion {
        demo: bool,
    },
    Home {
        demo: SocketAddr,
        config_path: PathBuf,
    },
    Demo {
        home: SocketAddr,
    },
}

pub(super) fn file_routes() -> Router<Arc<WebState>> {
    Router::new()
        .route("/api/files/{kind}/{operation}", post(import))
        .route("/api/files/backup", post(backup))
        .route("/api/files/export-gedcom", post(export_gedcom))
}

pub(super) async fn workspace_info(State(web): State<Arc<WebState>>) -> Json<Value> {
    let provider = web.orchestrator.as_ref().map(|assistant| {
        json!({
            "model": assistant.capabilities().model,
            "demo": assistant.provider_id() == "fake",
        })
    });
    Json(json!({
        "workspace": web.workspace,
        "assistant": web.orchestrator.is_some(),
        "provider": provider,
        "gedcom_limit": MAX_GEDCOM_BYTES,
        "backup_limit": MAX_BACKUP_BYTES,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FileKind {
    Gedcom,
    Backup,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Preview,
    Apply,
}

async fn import(
    State(web): State<Arc<WebState>>,
    Path((kind, operation)): Path<(FileKind, Operation)>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let _operation = web.file_operation.try_lock().map_err(|_| busy())?;
    let limit = match kind {
        FileKind::Gedcom => MAX_GEDCOM_BYTES,
        FileKind::Backup => MAX_BACKUP_BYTES,
    };
    let bytes = to_bytes(request.into_body(), limit)
        .await
        .map_err(|_| ApiError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: format!(
                "Fichier illisible ou supérieur à {} Mio.",
                limit / (1024 * 1024)
            ),
        })?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| ApiError::bad_request("Le fichier doit être encodé en UTF-8."))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let app = &web.application;

    match (kind, operation) {
        (FileKind::Gedcom, Operation::Preview) => {
            let parsed = app.gedcom_preview(text, "import depuis le navigateur")?;
            Ok(Json(
                json!({"counts": parsed.stats, "warnings": parsed.warnings}),
            ))
        }
        (FileKind::Gedcom, Operation::Apply) => {
            let parsed = app.gedcom_preview(text, "import depuis le navigateur")?;
            let report = app.import_gedcom(parsed, false).await?;
            Ok(Json(json!({"counts": report.imported})))
        }
        (FileKind::Backup, Operation::Preview) => {
            let report = app.json_preview(text, true).await?;
            if report.skipped_existing > 0 {
                return Err(ApiError {
                    status: StatusCode::CONFLICT,
                    message: "Cette sauvegarde contient des fiches déjà présentes. Pour la restaurer intégralement, ouvrez un arbre vide.".to_owned(),
                });
            }
            Ok(Json(
                json!({"counts": report.imported, "warnings": report.warnings}),
            ))
        }
        (FileKind::Backup, Operation::Apply) => {
            let report = app.import_json(text, false).await?;
            Ok(Json(
                json!({"counts": report.imported, "warnings": report.warnings}),
            ))
        }
    }
}

async fn backup(State(web): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let _operation = web.file_operation.try_lock().map_err(|_| busy())?;
    let text = web
        .application
        .export_portable_limited(MAX_BACKUP_BYTES)
        .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=genea-sauvegarde.json",
            ),
        ],
        text,
    )
        .into_response())
}

async fn export_gedcom(State(web): State<Arc<WebState>>) -> Result<Json<Value>, ApiError> {
    let _operation = web.file_operation.try_lock().map_err(|_| busy())?;
    let (text, warnings) = web.application.export_gedcom().await?;
    Ok(Json(json!({"text": text, "warnings": warnings})))
}

fn busy() -> ApiError {
    ApiError {
        status: StatusCode::CONFLICT,
        message: "Une opération de fichier est déjà en cours. Réessayez dans un instant."
            .to_owned(),
    }
}
