use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::ids::PersonId;
use crate::{validate_metadata, validate_optional_text, validate_single_line};

/// Free-form metadata attached to entities. Keys are namespaced by
/// convention (`gedcom.xref`, `import.batch`, ...), never used as invariants.
pub type Metadata = BTreeMap<String, String>;

/// How a name was recorded.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameKind {
    Birth,
    Married,
    AlsoKnownAs,
    Nickname,
    Religious,
    Other(String),
}

impl NameKind {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Birth => "birth".to_owned(),
            Self::Married => "married".to_owned(),
            Self::AlsoKnownAs => "aka".to_owned(),
            Self::Nickname => "nickname".to_owned(),
            Self::Religious => "religious".to_owned(),
            Self::Other(label) => format!("other:{label}"),
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        Ok(match code {
            "birth" => Self::Birth,
            "married" => Self::Married,
            "aka" => Self::AlsoKnownAs,
            "nickname" => Self::Nickname,
            "religious" => Self::Religious,
            other if other.starts_with("other:") => Self::Other(other["other:".len()..].to_owned()),
            other => {
                return Err(crate::error::unknown_value("name kind", other));
            }
        })
    }
}

/// A recorded name. Multiple names and variants are normal, not duplicates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonName {
    pub value: String,
    pub kind: NameKind,
    pub is_primary: bool,
}

impl PersonName {
    pub fn new(
        value: impl Into<String>,
        kind: NameKind,
        is_primary: bool,
    ) -> Result<Self, DomainError> {
        let value = validate_single_line("nom", &value.into(), 500)?;
        Ok(Self {
            value,
            kind,
            is_primary,
        })
    }

    pub fn simple(value: impl Into<String>) -> Result<Self, DomainError> {
        Self::new(value, NameKind::Birth, true)
    }
}

/// Recorded sex. Optional; never inferred from a name or a role.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sex {
    Female,
    Male,
    Intersex,
    Other(String),
}

impl Sex {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Female => "female".to_owned(),
            Self::Male => "male".to_owned(),
            Self::Intersex => "intersex".to_owned(),
            Self::Other(label) => format!("other:{label}"),
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        Ok(match code {
            "female" => Self::Female,
            "male" => Self::Male,
            "intersex" => Self::Intersex,
            other if other.starts_with("other:") => Self::Other(other["other:".len()..].to_owned()),
            other => return Err(crate::error::unknown_value("sex", other)),
        })
    }

    pub fn parse_user(value: &str) -> Result<Option<Self>, DomainError> {
        let value = value.trim().to_lowercase();
        if value.is_empty() {
            return Ok(None);
        }
        Ok(Some(match value.as_str() {
            "f" | "femme" | "female" | "féminin" | "feminin" => Self::Female,
            "m" | "homme" | "male" | "masculin" => Self::Male,
            "i" | "intersexe" | "intersex" => Self::Intersex,
            "u" | "inconnu" | "unknown" | "non renseigné" => return Ok(None),
            other => Self::Other(other.to_owned()),
        }))
    }
}

impl std::fmt::Display for Sex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Female => f.write_str("femme"),
            Self::Male => f.write_str("homme"),
            Self::Intersex => f.write_str("intersexe"),
            Self::Other(label) => f.write_str(label),
        }
    }
}

/// A person. Deliberately sparse: all descriptive fields except the name are
/// optional, and no family structure is embedded here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub id: PersonId,
    pub names: Vec<PersonName>,
    pub sex: Option<Sex>,
    pub notes: Option<String>,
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
    /// Monotonic revision used for optimistic concurrency checks.
    pub revision: u64,
}

impl Person {
    pub fn new(
        id: PersonId,
        names: Vec<PersonName>,
        sex: Option<Sex>,
        notes: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        let person = Self {
            id,
            names,
            sex,
            notes,
            metadata: Metadata::new(),
            archived_at: None,
            archive_reason: None,
            created_at: now,
            updated_at: now,
            revision: 1,
        };
        person.validate()?;
        Ok(person)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if self.names.is_empty() {
            return Err(DomainError::validation(
                "une personne doit avoir au moins un nom enregistré",
            ));
        }
        if self.names.len() > 32 {
            return Err(DomainError::validation(
                "une personne ne peut pas avoir plus de 32 noms",
            ));
        }
        let primaries = self.names.iter().filter(|name| name.is_primary).count();
        if primaries > 1 {
            return Err(DomainError::validation(
                "une personne ne peut pas avoir plus d'un nom principal",
            ));
        }
        for name in &self.names {
            if name.value.trim().is_empty() {
                return Err(DomainError::validation(
                    "les noms ne doivent pas être vides",
                ));
            }
            if name.value.len() > 500 {
                return Err(DomainError::validation("un nom dépasse 500 octets"));
            }
        }
        validate_optional_text("notes", self.notes.as_deref())?;
        validate_optional_text("motif d'archivage", self.archive_reason.as_deref())?;
        validate_metadata(&self.metadata)
    }

    /// Primary name if one is marked, otherwise the first recorded name.
    #[must_use]
    pub fn display_name(&self) -> &str {
        self.names
            .iter()
            .find(|name| name.is_primary)
            .or_else(|| self.names.first())
            .map_or("(sans nom)", |name| name.value.as_str())
    }

    /// Copy with the name values trimmed, the canonical form `validate`
    /// expects. Fields are public, so a literal-built or deserialized person
    /// can carry padding that `new` would have stripped; callers about to
    /// persist a person pass it through this door first.
    #[must_use]
    pub fn normalized(&self) -> Self {
        let mut copy = self.clone();
        for name in &mut copy.names {
            let trimmed = name.value.trim().to_owned();
            name.value = trimmed;
        }
        copy
    }

    #[must_use]
    pub fn primary_name(&self) -> Option<&PersonName> {
        self.names
            .iter()
            .find(|name| name.is_primary)
            .or_else(|| self.names.first())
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
    fn a_person_needs_a_name_but_not_a_date_sex_or_parents() {
        let person = Person::new(
            PersonId::new("p1").expect("id"),
            vec![PersonName::simple("Jeanne Inconnue").expect("nom")],
            None,
            None,
            now(),
        )
        .expect("valid person");
        assert!(person.sex.is_none());
        assert_eq!(person.display_name(), "Jeanne Inconnue");
    }

    #[test]
    fn multiple_primary_names_are_rejected() {
        let result = Person::new(
            PersonId::new("p1").expect("id"),
            vec![
                PersonName::new("A", NameKind::Birth, true).expect("nom"),
                PersonName::new("B", NameKind::Married, true).expect("nom"),
            ],
            None,
            None,
            now(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn name_variants_are_preserved_not_merged() {
        let person = Person::new(
            PersonId::new("p1").expect("id"),
            vec![
                PersonName::new("Marie Dupont", NameKind::Birth, true).expect("nom"),
                PersonName::new("Mariette", NameKind::Nickname, false).expect("nom"),
                PersonName::new("Marie Durand", NameKind::Married, false).expect("nom"),
            ],
            None,
            None,
            now(),
        )
        .expect("valid");
        assert_eq!(person.names.len(), 3);
        assert_eq!(person.display_name(), "Marie Dupont");
    }

    #[test]
    fn other_labels_survive_a_code_round_trip_even_when_they_repeat_the_prefix() {
        let kind = NameKind::Other("other:foo".to_owned());
        assert_eq!(NameKind::from_code(&kind.code()).expect("kind"), kind);
        assert_eq!(
            Sex::parse_user("Féminin").expect("sex"),
            Sex::parse_user("femme").expect("sex")
        );
    }
}
