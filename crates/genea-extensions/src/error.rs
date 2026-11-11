use genea_application::ApplicationError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ExtensionError {
    #[error("erreur d'E/S de l'extension : {0}")]
    Io(#[from] std::io::Error),

    #[error("manifeste invalide : {0}")]
    InvalidManifest(String),

    #[error("extension non approuvée : {0}")]
    Untrusted(String),

    #[error("permission refusée à l'extension {extension} : {permission}")]
    PermissionDenied {
        extension: String,
        permission: String,
    },

    #[error("point d'entrée introuvable : {0}")]
    EntrypointNotFound(String),

    #[error("protocole invalide : {0}")]
    Protocol(String),

    #[error("erreur JSON-RPC {code} : {message}")]
    Rpc { code: i32, message: String },

    #[error("délai dépassé en attendant l'extension ({0})")]
    Timeout(String),

    #[error("outil d'extension inconnu : {0}")]
    UnknownTool(String),

    #[error("erreur de sérialisation : {0}")]
    Serialization(String),

    #[error(transparent)]
    Application(#[from] ApplicationError),
}

impl From<serde_json::Error> for ExtensionError {
    fn from(error: serde_json::Error) -> Self {
        Self::Serialization(error.to_string())
    }
}

pub type ExtensionResult<T> = std::result::Result<T, ExtensionError>;
