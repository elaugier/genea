use genea_ai_api::AiError;
use genea_application::ApplicationError;
use genea_domain::DomainError;
use genea_storage_api::StorageError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OrchestratorError {
    #[error(transparent)]
    Ai(#[from] AiError),

    #[error(transparent)]
    Application(#[from] ApplicationError),

    #[error("conversation introuvable : {0}")]
    ConversationNotFound(String),

    #[error("le message est vide")]
    EmptyMessage,

    #[error("un tour est déjà en cours dans la conversation {0} ; attendez sa réponse")]
    ConversationBusy(String),

    #[error("erreur de sérialisation : {0}")]
    Serialization(#[from] serde_json::Error),
}

#[derive(Debug, Error)]
pub enum ToolError {
    #[error("outil inconnu : {0}")]
    UnknownTool(String),

    #[error("arguments invalides pour l'outil {tool} : {message}")]
    InvalidArguments { tool: String, message: String },

    #[error("entité introuvable : {0}")]
    NotFound(String),

    #[error(transparent)]
    Domain(#[from] DomainError),

    #[error(transparent)]
    Storage(#[from] StorageError),

    #[error(transparent)]
    Application(#[from] ApplicationError),
}

impl ToolError {
    #[must_use]
    pub fn invalid(tool: &str, message: impl Into<String>) -> Self {
        Self::InvalidArguments {
            tool: tool.to_owned(),
            message: message.into(),
        }
    }
}

pub type ToolResult<T> = std::result::Result<T, ToolError>;
