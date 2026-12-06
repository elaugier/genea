use genea_domain::DomainError;
use genea_storage_api::StorageError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApplicationError {
    #[error(transparent)]
    Domain(#[from] DomainError),

    #[error(transparent)]
    Storage(#[from] StorageError),

    #[error("{kind} not found: {id}")]
    NotFound { kind: &'static str, id: String },

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("proposal {0} is not pending")]
    ProposalNotPending(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialisation error: {0}")]
    Serialization(String),
}

impl ApplicationError {
    /// Whether retrying the same operation later may succeed (backend or
    /// file-system failure), as opposed to a rejection of the request itself.
    #[must_use]
    pub const fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Storage(StorageError::Backend(_) | StorageError::Io(_)) | Self::Io(_)
        )
    }

    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::Domain(error) => error.user_message(),
            Self::Storage(StorageError::NotFound { kind, id }) => {
                format!("{kind} introuvable : {id}")
            }
            Self::Storage(StorageError::Conflict(_)) => {
                "La donnée a été modifiée entre-temps ou existe déjà ; rechargez puis réessayez."
                    .to_owned()
            }
            Self::Storage(StorageError::Backend(_) | StorageError::Io(_)) => {
                "Le stockage est momentanément indisponible ; réessayez.".to_owned()
            }
            Self::Storage(StorageError::Unsupported(_)) => {
                "Cette opération n'est pas prise en charge par le stockage configuré.".to_owned()
            }
            Self::Storage(StorageError::InvalidData(_) | StorageError::Serialization(_)) => {
                "Une donnée enregistrée est illisible ; consultez le journal.".to_owned()
            }
            Self::NotFound { kind, id } => format!("{kind} introuvable : {id}"),
            Self::InvalidInput(message) | Self::Conflict(message) => message.clone(),
            Self::ProposalNotPending(id) => {
                format!("La proposition {id} a déjà été traitée.")
            }
            Self::Io(error) => format!("Erreur de fichier : {error}"),
            Self::Serialization(message) => format!("Erreur de sérialisation : {message}"),
        }
    }
}

impl From<serde_json::Error> for ApplicationError {
    fn from(error: serde_json::Error) -> Self {
        Self::Serialization(error.to_string())
    }
}

pub type AppResult<T> = std::result::Result<T, ApplicationError>;
