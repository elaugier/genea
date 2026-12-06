use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::ids::SourceId;
use crate::person::Metadata;
use crate::{validate_metadata, validate_optional_text, validate_single_line};

/// Broad categories of sources. The category does not imply reliability.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    CivilRegister,
    ParishRegister,
    Archive,
    Document,
    Photograph,
    OralTestimony,
    Publication,
    Database,
    Other(String),
}

impl SourceKind {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::CivilRegister => "civil_register".to_owned(),
            Self::ParishRegister => "parish_register".to_owned(),
            Self::Archive => "archive".to_owned(),
            Self::Document => "document".to_owned(),
            Self::Photograph => "photograph".to_owned(),
            Self::OralTestimony => "oral_testimony".to_owned(),
            Self::Publication => "publication".to_owned(),
            Self::Database => "database".to_owned(),
            Self::Other(label) => format!("other:{label}"),
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        Ok(match code {
            "civil_register" => Self::CivilRegister,
            "parish_register" => Self::ParishRegister,
            "archive" => Self::Archive,
            "document" => Self::Document,
            "photograph" => Self::Photograph,
            "oral_testimony" => Self::OralTestimony,
            "publication" => Self::Publication,
            "database" => Self::Database,
            other if other.starts_with("other:") => Self::Other(other["other:".len()..].to_owned()),
            other => return Err(crate::error::unknown_value("nature de la source", other)),
        })
    }

    pub fn parse_user(value: &str) -> Result<Self, DomainError> {
        let normalized = value.trim().to_lowercase();
        Ok(match normalized.as_str() {
            "état civil" | "etat civil" | "civil" | "civil_register" => Self::CivilRegister,
            "registre paroissial" | "paroisse" | "parish" | "parish_register" => {
                Self::ParishRegister
            }
            "archive" | "archives" => Self::Archive,
            "document" | "acte" => Self::Document,
            "photo" | "photographie" | "photograph" => Self::Photograph,
            "témoignage" | "temoin" | "oral" | "oral_testimony" => Self::OralTestimony,
            "publication" | "livre" | "book" => Self::Publication,
            "base" | "database" => Self::Database,
            other => Self::Other(validate_single_line("nature de la source", other, 100)?),
        })
    }

    #[must_use]
    pub fn label_fr(&self) -> String {
        match self {
            Self::CivilRegister => "état civil".to_owned(),
            Self::ParishRegister => "registre paroissial".to_owned(),
            Self::Archive => "archive".to_owned(),
            Self::Document => "document".to_owned(),
            Self::Photograph => "photographie".to_owned(),
            Self::OralTestimony => "témoignage".to_owned(),
            Self::Publication => "publication".to_owned(),
            Self::Database => "base de données".to_owned(),
            Self::Other(label) => label.clone(),
        }
    }
}

/// A source: a document, register, archive item, testimony, etc.
///
/// A source can exist before it is linked to any assertion, and an assertion
/// can exist without a source (hypothesis). The link is made explicitly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub id: SourceId,
    pub kind: SourceKind,
    pub title: String,
    pub archive_reference: Option<String>,
    pub repository: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub consultation_notes: Option<String>,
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

impl Source {
    pub fn new(
        id: SourceId,
        kind: SourceKind,
        title: impl Into<String>,
        now: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        let source = Self {
            id,
            kind,
            title: validate_single_line("titre de la source", &title.into(), 1000)?,
            archive_reference: None,
            repository: None,
            description: None,
            url: None,
            consultation_notes: None,
            metadata: Metadata::new(),
            archived_at: None,
            archive_reason: None,
            created_at: now,
            updated_at: now,
            revision: 1,
        };
        source.validate()?;
        Ok(source)
    }

    /// Copy with the title trimmed: the canonical form `validate` expects.
    #[must_use]
    pub fn normalized(&self) -> Self {
        let mut copy = self.clone();
        copy.title = copy.title.trim().to_owned();
        copy
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        validate_single_line("titre de la source", &self.title, 1000)?;
        validate_optional_text("référence d'archive", self.archive_reference.as_deref())?;
        validate_optional_text("dépôt", self.repository.as_deref())?;
        validate_optional_text("description de la source", self.description.as_deref())?;
        validate_optional_text("notes de consultation", self.consultation_notes.as_deref())?;
        if let Some(url) = &self.url {
            let url = url.trim();
            if url.len() > 4096 {
                return Err(DomainError::validation(
                    "l'URL de la source est trop longue",
                ));
            }
            if !url.starts_with("http://")
                && !url.starts_with("https://")
                && !url.starts_with("file://")
            {
                return Err(DomainError::validation(
                    "l'URL de la source doit commencer par http://, https:// ou file://",
                ));
            }
        }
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

    #[test]
    fn a_source_needs_a_title() {
        let now = DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp");
        let result = Source::new(
            SourceId::new("s1").expect("id"),
            SourceKind::Archive,
            "   ",
            now,
        );
        assert!(result.is_err());
    }

    #[test]
    fn source_urls_are_restricted_to_safe_schemes() {
        let now = DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp");
        let mut source = Source::new(
            SourceId::new("s1").expect("id"),
            SourceKind::Archive,
            "Registre",
            now,
        )
        .expect("valid");
        source.url = Some("javascript:alert(1)".to_owned());
        assert!(source.validate().is_err());
        source.url = Some("https://archives.example.org/1".to_owned());
        assert!(source.validate().is_ok());
    }
}
