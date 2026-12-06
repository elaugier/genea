use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::ids::{AssertionId, EventId, MediaId, PersonId, RelationshipId, SourceId};
use crate::{validate_optional_text, validate_required_text};

/// What an assertion is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum SubjectRef {
    Person(PersonId),
    Event(EventId),
    Relationship(RelationshipId),
    Media(MediaId),
}

impl SubjectRef {
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Person(_) => "person",
            Self::Event(_) => "event",
            Self::Relationship(_) => "relationship",
            Self::Media(_) => "media",
        }
    }

    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Person(id) => id.as_str(),
            Self::Event(id) => id.as_str(),
            Self::Relationship(id) => id.as_str(),
            Self::Media(id) => id.as_str(),
        }
    }

    /// Stable textual form used in indexes: `person:<id>`.
    #[must_use]
    pub fn code(&self) -> String {
        format!("{}:{}", self.kind(), self.id())
    }

    pub fn from_parts(kind: &str, id: &str) -> Result<Self, DomainError> {
        Ok(match kind {
            "person" => Self::Person(PersonId::new(id)?),
            "event" => Self::Event(EventId::new(id)?),
            "relationship" => Self::Relationship(RelationshipId::new(id)?),
            "media" => Self::Media(MediaId::new(id)?),
            other => return Err(crate::error::unknown_value("assertion subject", other)),
        })
    }
}

/// Epistemic status of an assertion. Contradictory assertions can coexist:
/// the model records hypotheses instead of silently picking one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssertionStatus {
    /// Supported by at least one identified source.
    Documented,
    /// A working hypothesis, not (yet) supported by a source.
    Hypothetical,
    /// Contradicted by another assertion or source.
    Disputed,
    /// Explicitly rejected by the researcher, kept for traceability.
    Refuted,
    /// Provenance is known but the interpretation remains uncertain.
    Uncertain,
}

impl AssertionStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Documented => "documented",
            Self::Hypothetical => "hypothetical",
            Self::Disputed => "disputed",
            Self::Refuted => "refuted",
            Self::Uncertain => "uncertain",
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        Ok(match code {
            "documented" => Self::Documented,
            "hypothetical" => Self::Hypothetical,
            "disputed" => Self::Disputed,
            "refuted" => Self::Refuted,
            "uncertain" => Self::Uncertain,
            other => return Err(crate::error::unknown_value("assertion status", other)),
        })
    }

    pub fn parse_user(value: &str) -> Result<Self, DomainError> {
        Ok(match value.trim().to_lowercase().as_str() {
            "documenté" | "documente" | "documented" => Self::Documented,
            "hypothèse" | "hypothese" | "hypothetical" => Self::Hypothetical,
            "contesté" | "conteste" | "disputed" => Self::Disputed,
            "réfuté" | "refute" | "refuted" => Self::Refuted,
            "incertain" | "uncertain" | "" => Self::Uncertain,
            other => return Err(crate::error::unknown_value("assertion status", other)),
        })
    }

    #[must_use]
    pub const fn label_fr(self) -> &'static str {
        match self {
            Self::Documented => "documenté",
            Self::Hypothetical => "hypothèse",
            Self::Disputed => "contesté",
            Self::Refuted => "réfuté",
            Self::Uncertain => "incertain",
        }
    }
}

/// A proposition about a person, event, relationship or media object.
///
/// MVP scope: the proposition is free text. Future versions may add a typed
/// claim (field, value) while keeping this record and its provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assertion {
    pub id: AssertionId,
    pub subject: SubjectRef,
    pub proposition: String,
    pub status: AssertionStatus,
    /// Sources justifying or discussing this assertion.
    pub source_ids: Vec<SourceId>,
    /// Person, archive, researcher or AI that proposed it.
    pub author: Option<String>,
    /// Optional confidence, 1..=100. Not a substitute for status.
    pub confidence: Option<u8>,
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

impl Assertion {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: AssertionId,
        subject: SubjectRef,
        proposition: impl Into<String>,
        status: AssertionStatus,
        source_ids: Vec<SourceId>,
        author: Option<String>,
        confidence: Option<u8>,
        now: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        let assertion = Self {
            id,
            subject,
            proposition: validate_required_text(
                "proposition de l'assertion",
                &proposition.into(),
                10_000,
            )?,
            status,
            source_ids,
            author,
            confidence,
            archived_at: None,
            archive_reason: None,
            created_at: now,
            updated_at: now,
            revision: 1,
        };
        assertion.validate()?;
        Ok(assertion)
    }

    /// Copy with the proposition trimmed: the canonical form `validate`
    /// expects.
    #[must_use]
    pub fn normalized(&self) -> Self {
        let mut copy = self.clone();
        copy.proposition = copy.proposition.trim().to_owned();
        copy
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        validate_required_text("proposition de l'assertion", &self.proposition, 10_000)?;
        if self.source_ids.len() > 100 {
            return Err(DomainError::validation(
                "une assertion ne peut pas référencer plus de 100 sources",
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for source in &self.source_ids {
            if !seen.insert(source) {
                return Err(DomainError::validation(
                    "la même source est référencée deux fois par une assertion",
                ));
            }
        }
        if let Some(author) = &self.author
            && author.len() > 500
        {
            return Err(DomainError::validation(
                "l'auteur de l'assertion est trop long",
            ));
        }
        if let Some(confidence) = self.confidence
            && !(1..=100).contains(&confidence)
        {
            return Err(DomainError::validation(
                "la confiance d'une assertion doit être comprise entre 1 et 100",
            ));
        }
        validate_optional_text("motif d'archivage", self.archive_reason.as_deref())?;
        Ok(())
    }

    pub fn touch(&mut self, now: DateTime<Utc>) {
        self.updated_at = now;
        self.revision = self.revision.saturating_add(1);
    }

    #[must_use]
    pub fn has_source(&self, source_id: &SourceId) -> bool {
        self.source_ids.contains(source_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp")
    }

    fn assertion(proposition: &str, status: AssertionStatus) -> Assertion {
        Assertion::new(
            AssertionId::new("a1").expect("id"),
            SubjectRef::Person(PersonId::new("p1").expect("id")),
            proposition,
            status,
            vec![],
            Some("chercheur".to_owned()),
            None,
            now(),
        )
        .expect("valid")
    }

    #[test]
    fn contradictory_hypotheses_can_coexist() {
        let one = assertion("Né en 1800 à Lyon", AssertionStatus::Hypothetical);
        let two = assertion("Né en 1801 à Paris", AssertionStatus::Hypothetical);
        assert_eq!(one.subject, two.subject);
        assert_ne!(one.proposition, two.proposition);
    }

    #[test]
    fn documented_assertions_can_still_have_no_source() {
        // The status is a claim by the researcher; provenance remains explicit.
        let value = assertion("Acte de naissance", AssertionStatus::Documented);
        assert!(value.source_ids.is_empty());
    }

    #[test]
    fn duplicate_sources_are_rejected() {
        let result = Assertion::new(
            AssertionId::new("a1").expect("id"),
            SubjectRef::Person(PersonId::new("p1").expect("id")),
            "Né en 1800",
            AssertionStatus::Documented,
            vec![
                SourceId::new("s1").expect("id"),
                SourceId::new("s1").expect("id"),
            ],
            None,
            None,
            now(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn confidence_range_is_enforced() {
        let result = Assertion::new(
            AssertionId::new("a1").expect("id"),
            SubjectRef::Person(PersonId::new("p1").expect("id")),
            "Né en 1800",
            AssertionStatus::Uncertain,
            vec![],
            None,
            Some(0),
            now(),
        );
        assert!(result.is_err());
    }
}
