use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::ids::{AssertionId, EventId, MediaId, PersonId, SourceId};
use crate::person::Metadata;
use crate::{
    validate_metadata, validate_optional_text, validate_required_text, validate_single_line,
};

/// Kind of media object. The MIME type is authoritative for rendering.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Photograph,
    DocumentScan,
    Audio,
    Video,
    Map,
    Other(String),
}

impl MediaKind {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Photograph => "photograph".to_owned(),
            Self::DocumentScan => "document_scan".to_owned(),
            Self::Audio => "audio".to_owned(),
            Self::Video => "video".to_owned(),
            Self::Map => "map".to_owned(),
            Self::Other(label) => format!("other:{label}"),
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        Ok(match code {
            "photograph" => Self::Photograph,
            "document_scan" => Self::DocumentScan,
            "audio" => Self::Audio,
            "video" => Self::Video,
            "map" => Self::Map,
            other if other.starts_with("other:") => Self::Other(other["other:".len()..].to_owned()),
            other => return Err(crate::error::unknown_value("media kind", other)),
        })
    }

    #[must_use]
    pub fn label_fr(&self) -> String {
        match self {
            Self::Photograph => "photographie".to_owned(),
            Self::DocumentScan => "document numérisé".to_owned(),
            Self::Audio => "audio".to_owned(),
            Self::Video => "vidéo".to_owned(),
            Self::Map => "carte".to_owned(),
            Self::Other(label) => label.clone(),
        }
    }
}

/// Target of a media association. Media is never stored inside a person.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum MediaTarget {
    Person(PersonId),
    Event(EventId),
    Source(SourceId),
    Assertion(AssertionId),
}

impl MediaTarget {
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Person(_) => "person",
            Self::Event(_) => "event",
            Self::Source(_) => "source",
            Self::Assertion(_) => "assertion",
        }
    }

    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Person(id) => id.as_str(),
            Self::Event(id) => id.as_str(),
            Self::Source(id) => id.as_str(),
            Self::Assertion(id) => id.as_str(),
        }
    }

    pub fn from_parts(kind: &str, id: &str) -> Result<Self, DomainError> {
        Ok(match kind {
            "person" => Self::Person(PersonId::new(id)?),
            "event" => Self::Event(EventId::new(id)?),
            "source" => Self::Source(SourceId::new(id)?),
            "assertion" => Self::Assertion(AssertionId::new(id)?),
            other => return Err(crate::error::unknown_value("media target", other)),
        })
    }
}

/// Metadata about a media object stored outside the genealogical database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Media {
    pub id: MediaId,
    pub kind: MediaKind,
    pub mime_type: String,
    pub file_name: String,
    /// Opaque key returned by the media store. Never a user-supplied path.
    pub storage_key: String,
    /// SHA-256 of the object bytes, lowercase hexadecimal.
    pub content_hash: String,
    pub byte_size: u64,
    pub caption: Option<String>,
    pub metadata: Metadata,
    /// Logical deletion timestamp. Archived entities are hidden from normal
    /// application views but remain recoverable and auditable.
    #[serde(default)]
    pub archived_at: Option<DateTime<Utc>>,
    /// Human-readable reason captured when the entity was archived.
    #[serde(default)]
    pub archive_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub revision: u64,
}

impl Media {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: MediaId,
        kind: MediaKind,
        mime_type: impl Into<String>,
        file_name: impl Into<String>,
        storage_key: impl Into<String>,
        content_hash: impl Into<String>,
        byte_size: u64,
        caption: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        let media = Self {
            id,
            kind,
            mime_type: mime_type.into(),
            file_name: file_name.into(),
            storage_key: storage_key.into(),
            content_hash: content_hash.into(),
            byte_size,
            caption,
            metadata: Metadata::new(),
            archived_at: None,
            archive_reason: None,
            created_at: now,
            updated_at: now,
            revision: 1,
        };
        media.validate()?;
        Ok(media)
    }

    /// Copy with the file name and MIME type trimmed: the canonical form
    /// `validate` expects.
    #[must_use]
    pub fn normalized(&self) -> Self {
        let mut copy = self.clone();
        copy.file_name = copy.file_name.trim().to_owned();
        copy.mime_type = copy.mime_type.trim().to_owned();
        copy
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        let mime = self.mime_type.trim();
        if mime.is_empty()
            || !mime.contains('/')
            || mime.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(DomainError::validation("type MIME de média invalide"));
        }
        if mime.len() > 255 {
            return Err(DomainError::validation("type MIME de média trop long"));
        }
        let file_name = validate_single_line("nom de fichier du média", &self.file_name, 500)?;
        if file_name.contains('/') || file_name.contains('\\') {
            return Err(DomainError::validation(
                "le nom de fichier du média ne doit pas contenir de séparateur de chemin",
            ));
        }
        let storage_key =
            validate_required_text("clé de stockage du média", &self.storage_key, 500)?;
        if storage_key.chars().any(char::is_control) {
            return Err(DomainError::validation(
                "la clé de stockage du média ne doit pas contenir de caractère de contrôle",
            ));
        }
        // An opaque store key, never a path that could leave the store.
        if storage_key.contains('\\')
            || storage_key.starts_with('/')
            || storage_key
                .split('/')
                .any(|segment| segment == ".." || segment == ".")
        {
            return Err(DomainError::validation(
                "la clé de stockage du média ne doit pas être un chemin relatif ou absolu",
            ));
        }
        let hash = self.content_hash.trim();
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(DomainError::validation(
                "l'empreinte du média doit comporter 64 caractères hexadécimaux",
            ));
        }
        if !hash.bytes().all(|byte| !byte.is_ascii_uppercase()) {
            return Err(DomainError::validation(
                "l'empreinte du média doit être en hexadécimal minuscule",
            ));
        }
        validate_optional_text("légende du média", self.caption.as_deref())?;
        validate_optional_text("motif d'archivage", self.archive_reason.as_deref())?;
        validate_metadata(&self.metadata)
    }

    pub fn touch(&mut self, now: DateTime<Utc>) {
        self.updated_at = now;
        self.revision = self.revision.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp")
    }

    #[test]
    fn hash_and_mime_are_validated() {
        let bad_hash = Media::new(
            MediaId::new("m1").expect("id"),
            MediaKind::Photograph,
            "image/jpeg",
            "photo.jpg",
            "aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "not-a-hash",
            12,
            None,
            now(),
        );
        assert!(bad_hash.is_err());

        let media = Media::new(
            MediaId::new("m1").expect("id"),
            MediaKind::Photograph,
            "image/jpeg",
            "photo.jpg",
            "aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "a".repeat(64),
            12,
            None,
            now(),
        );
        assert!(media.is_ok());
    }

    #[test]
    fn file_names_cannot_escape_the_media_root() {
        let result = Media::new(
            MediaId::new("m1").expect("id"),
            MediaKind::DocumentScan,
            "application/pdf",
            "../secret.pdf",
            "aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "a".repeat(64),
            12,
            None,
            now(),
        );
        assert!(result.is_err());
    }
}
