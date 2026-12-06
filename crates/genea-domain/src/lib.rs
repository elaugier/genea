//! The genealogical domain.
//!
//! This crate deliberately has no dependency on `SQLite`, HTTP, terminal UI or
//! any model provider. It models what genealogists assert about people,
//! events, relationships, sources and media, including uncertainty and
//! contradictory hypotheses.
//!
//! Design rules encoded here:
//! * A person does not need a birth date, a death date, a known sex or known
//!   parents.
//! * Parent/child links have a nature (biological, adoptive, legal, ...).
//!   Several link kinds may coexist between the same people.
//! * An assertion is a fallible proposition supported by zero or more
//!   sources. Contradictory assertions coexist; they are not merged.
//! * Dates are genealogical dates: approximate, bounded, uncertain and
//!   sometimes only known as a text fragment. No precision is invented.

#![forbid(unsafe_code)]

pub mod assertion;
pub mod date;
pub mod error;
pub mod event;
pub mod ids;
pub mod media;
pub mod person;
pub mod relationship;
pub mod source;

pub use assertion::{Assertion, AssertionStatus, SubjectRef};
pub use date::{CalendarDate, DateQualifier, GenealogicalDate};
pub use error::DomainError;
pub use event::{Event, EventKind, EventParticipant, ParticipantRole, Place};
pub use ids::{AssertionId, EntityKind, EventId, MediaId, PersonId, RelationshipId, SourceId};
pub use media::{Media, MediaKind, MediaTarget};
pub use person::{Metadata, NameKind, Person, PersonName, Sex};
pub use relationship::{
    ParentChildKind, Relationship, RelationshipKind, RelationshipParticipant, RelationshipRole,
    SiblingKind, SpousalKind,
};
pub use source::{Source, SourceKind};

/// Maximum accepted size for free-text notes and descriptions.
pub const MAX_TEXT_LEN: usize = 100_000;

/// Validate a metadata map: bounded size, non-empty keys, bounded values.
pub fn validate_metadata(metadata: &Metadata) -> Result<(), DomainError> {
    if metadata.len() > 128 {
        return Err(DomainError::validation(
            "les métadonnées ne peuvent pas contenir plus de 128 entrées",
        ));
    }
    for (key, value) in metadata {
        if key.trim().is_empty() {
            return Err(DomainError::validation(
                "les clés de métadonnées ne doivent pas être vides",
            ));
        }
        if key.len() > 128 || value.len() > 4096 {
            return Err(DomainError::validation(
                "clé ou valeur de métadonnée trop longue",
            ));
        }
    }
    Ok(())
}

/// Validate optional free text (trimmed, bounded).
pub(crate) fn validate_optional_text(field: &str, value: Option<&str>) -> Result<(), DomainError> {
    if let Some(text) = value
        && text.len() > MAX_TEXT_LEN
    {
        return Err(DomainError::validation(format!(
            "{field} dépasse {MAX_TEXT_LEN} octets"
        )));
    }
    Ok(())
}

/// Validate required free text and return its trimmed form.
pub(crate) fn validate_required_text(
    field: &str,
    value: &str,
    max_len: usize,
) -> Result<String, DomainError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(DomainError::validation(format!(
            "{field} ne doit pas être vide"
        )));
    }
    if trimmed.len() > max_len {
        return Err(DomainError::validation(format!(
            "{field} dépasse {max_len} octets"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Validate a required single-line label (name, title, place, …). These
/// values are written on one line by line-oriented exports such as GEDCOM, so
/// line breaks and NUL are rejected at the source.
pub(crate) fn validate_single_line(
    field: &str,
    value: &str,
    max_len: usize,
) -> Result<String, DomainError> {
    if value.trim().contains(['\n', '\r', '\0']) {
        return Err(DomainError::validation(format!(
            "{field} doit tenir sur une seule ligne"
        )));
    }
    validate_required_text(field, value, max_len)
}
