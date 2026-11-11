use thiserror::Error;

/// Structured domain errors. Callers can distinguish invalid user input from
/// unknown values and invalid dates without parsing error strings.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    #[error("validation error: {0}")]
    Validation(String),
    #[error("invalid genealogical date: {0}")]
    InvalidDate(String),
    #[error("unknown {kind}: {value}")]
    UnknownValue { kind: &'static str, value: String },
}

impl DomainError {
    #[must_use]
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation(message.into())
    }

    #[must_use]
    pub fn invalid_date(message: impl Into<String>) -> Self {
        Self::InvalidDate(message.into())
    }
}

impl DomainError {
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::Validation(message) | Self::InvalidDate(message) => message.clone(),
            Self::UnknownValue { kind, value } => format!("valeur inconnue pour {kind} : {value}"),
        }
    }
}

/// Helper for parsing stable string codes from storage.
pub(crate) fn unknown_value(kind: &'static str, value: impl Into<String>) -> DomainError {
    DomainError::UnknownValue {
        kind,
        value: value.into(),
    }
}
