use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::date::GenealogicalDate;
use crate::error::DomainError;
use crate::ids::{PersonId, RelationshipId};
use crate::person::Metadata;
use crate::{validate_metadata, validate_optional_text, validate_single_line};

/// The nature of a parent/child link. Links of different natures may coexist.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParentChildKind {
    Biological,
    Adoptive,
    Step,
    Foster,
    Guardian,
    Unknown,
    Other(String),
}

/// The nature of a couple link.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpousalKind {
    Marriage,
    CivilUnion,
    Partnership,
    Informal,
    Unknown,
    Other(String),
}

/// The nature of a sibling link. Full/half siblings are assertions, not
/// deductions from a family tree view.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiblingKind {
    Full,
    Half,
    Adoptive,
    Step,
    Unknown,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelationshipKind {
    ParentChild { kind: ParentChildKind },
    Spousal { kind: SpousalKind },
    Sibling { kind: SiblingKind },
    Other { label: String },
}

impl RelationshipKind {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::ParentChild { kind } => format!("parent_child:{}", parent_child_code(kind)),
            Self::Spousal { kind } => format!("spousal:{}", spousal_code(kind)),
            Self::Sibling { kind } => format!("sibling:{}", sibling_code(kind)),
            Self::Other { label } => format!("other:{label}"),
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        let (family, detail) = code
            .split_once(':')
            .ok_or_else(|| crate::error::unknown_value("relationship kind", code))?;
        Ok(match family {
            "parent_child" => Self::ParentChild {
                kind: parse_parent_child(detail)?,
            },
            "spousal" => Self::Spousal {
                kind: parse_spousal(detail)?,
            },
            "sibling" => Self::Sibling {
                kind: parse_sibling(detail)?,
            },
            "other" => Self::Other {
                label: validate_single_line("libellé de relation", detail, 100)?,
            },
            _ => return Err(crate::error::unknown_value("relationship kind", code)),
        })
    }

    pub fn parse_user(value: &str) -> Result<Self, DomainError> {
        let normalized = value.trim().to_lowercase();
        Ok(match normalized.as_str() {
            "parent" | "parent-child" | "parent_child" | "parenté" | "filiation" => {
                Self::ParentChild {
                    kind: ParentChildKind::Biological,
                }
            }
            "adoption" | "adoptif" | "adoptive" => Self::ParentChild {
                kind: ParentChildKind::Adoptive,
            },
            "tuteur" | "guardian" | "tutelle" => Self::ParentChild {
                kind: ParentChildKind::Guardian,
            },
            "mariage" | "marriage" | "époux" | "epoux" => Self::Spousal {
                kind: SpousalKind::Marriage,
            },
            "union" | "partenariat" | "partnership" => Self::Spousal {
                kind: SpousalKind::Partnership,
            },
            "fratrie" | "sibling" | "frère" | "soeur" | "sœur" => Self::Sibling {
                kind: SiblingKind::Unknown,
            },
            other => Self::Other {
                label: validate_single_line("libellé de relation", other, 100)?,
            },
        })
    }

    #[must_use]
    pub fn label_fr(&self) -> String {
        match self {
            Self::ParentChild { kind } => {
                format!("filiation ({})", parent_child_label(kind))
            }
            Self::Spousal { kind } => format!("union ({})", spousal_label(kind)),
            Self::Sibling { kind } => format!("fratrie ({})", sibling_label(kind)),
            Self::Other { label } => label.clone(),
        }
    }
}

fn parent_child_code(kind: &ParentChildKind) -> String {
    match kind {
        ParentChildKind::Biological => "biological".to_owned(),
        ParentChildKind::Adoptive => "adoptive".to_owned(),
        ParentChildKind::Step => "step".to_owned(),
        ParentChildKind::Foster => "foster".to_owned(),
        ParentChildKind::Guardian => "guardian".to_owned(),
        ParentChildKind::Unknown => "unknown".to_owned(),
        ParentChildKind::Other(label) => format!("other:{label}"),
    }
}

fn parse_parent_child(code: &str) -> Result<ParentChildKind, DomainError> {
    Ok(match code {
        "biological" => ParentChildKind::Biological,
        "adoptive" => ParentChildKind::Adoptive,
        "step" => ParentChildKind::Step,
        "foster" => ParentChildKind::Foster,
        "guardian" => ParentChildKind::Guardian,
        "unknown" => ParentChildKind::Unknown,
        other if other.starts_with("other:") => {
            ParentChildKind::Other(other["other:".len()..].to_owned())
        }
        other => return Err(crate::error::unknown_value("parent/child kind", other)),
    })
}

fn parent_child_label(kind: &ParentChildKind) -> String {
    match kind {
        ParentChildKind::Biological => "biologique".to_owned(),
        ParentChildKind::Adoptive => "adoptive".to_owned(),
        ParentChildKind::Step => "belle-filiation".to_owned(),
        ParentChildKind::Foster => "accueil".to_owned(),
        ParentChildKind::Guardian => "tutelle".to_owned(),
        ParentChildKind::Unknown => "nature inconnue".to_owned(),
        ParentChildKind::Other(label) => label.clone(),
    }
}

fn spousal_code(kind: &SpousalKind) -> String {
    match kind {
        SpousalKind::Marriage => "marriage".to_owned(),
        SpousalKind::CivilUnion => "civil_union".to_owned(),
        SpousalKind::Partnership => "partnership".to_owned(),
        SpousalKind::Informal => "informal".to_owned(),
        SpousalKind::Unknown => "unknown".to_owned(),
        SpousalKind::Other(label) => format!("other:{label}"),
    }
}

fn parse_spousal(code: &str) -> Result<SpousalKind, DomainError> {
    Ok(match code {
        "marriage" => SpousalKind::Marriage,
        "civil_union" => SpousalKind::CivilUnion,
        "partnership" => SpousalKind::Partnership,
        "informal" => SpousalKind::Informal,
        "unknown" => SpousalKind::Unknown,
        other if other.starts_with("other:") => {
            SpousalKind::Other(other["other:".len()..].to_owned())
        }
        other => return Err(crate::error::unknown_value("spousal kind", other)),
    })
}

fn spousal_label(kind: &SpousalKind) -> String {
    match kind {
        SpousalKind::Marriage => "mariage".to_owned(),
        SpousalKind::CivilUnion => "union civile".to_owned(),
        SpousalKind::Partnership => "partenariat".to_owned(),
        SpousalKind::Informal => "union libre".to_owned(),
        SpousalKind::Unknown => "nature inconnue".to_owned(),
        SpousalKind::Other(label) => label.clone(),
    }
}

fn sibling_code(kind: &SiblingKind) -> String {
    match kind {
        SiblingKind::Full => "full".to_owned(),
        SiblingKind::Half => "half".to_owned(),
        SiblingKind::Adoptive => "adoptive".to_owned(),
        SiblingKind::Step => "step".to_owned(),
        SiblingKind::Unknown => "unknown".to_owned(),
        SiblingKind::Other(label) => format!("other:{label}"),
    }
}

fn parse_sibling(code: &str) -> Result<SiblingKind, DomainError> {
    Ok(match code {
        "full" => SiblingKind::Full,
        "half" => SiblingKind::Half,
        "adoptive" => SiblingKind::Adoptive,
        "step" => SiblingKind::Step,
        "unknown" => SiblingKind::Unknown,
        other if other.starts_with("other:") => {
            SiblingKind::Other(other["other:".len()..].to_owned())
        }
        other => return Err(crate::error::unknown_value("sibling kind", other)),
    })
}

fn sibling_label(kind: &SiblingKind) -> String {
    match kind {
        SiblingKind::Full => "germains".to_owned(),
        SiblingKind::Half => "demi-frères/sœurs".to_owned(),
        SiblingKind::Adoptive => "adoptive".to_owned(),
        SiblingKind::Step => "belle-fratrie".to_owned(),
        SiblingKind::Unknown => "nature inconnue".to_owned(),
        SiblingKind::Other(label) => label.clone(),
    }
}

/// Role in a relationship.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipRole {
    Parent,
    Child,
    Spouse,
    Sibling,
    Other(String),
}

impl RelationshipRole {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Parent => "parent".to_owned(),
            Self::Child => "child".to_owned(),
            Self::Spouse => "spouse".to_owned(),
            Self::Sibling => "sibling".to_owned(),
            Self::Other(label) => format!("other:{label}"),
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        Ok(match code {
            "parent" => Self::Parent,
            "child" => Self::Child,
            "spouse" => Self::Spouse,
            "sibling" => Self::Sibling,
            other if other.starts_with("other:") => Self::Other(other["other:".len()..].to_owned()),
            other => return Err(crate::error::unknown_value("relationship role", other)),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationshipParticipant {
    pub person_id: PersonId,
    pub role: RelationshipRole,
}

impl RelationshipParticipant {
    #[must_use]
    pub fn new(person_id: PersonId, role: RelationshipRole) -> Self {
        Self { person_id, role }
    }
}

/// A relationship between people. It is represented as a set of participants
/// with roles, which keeps the model independent from any tree rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relationship {
    pub id: RelationshipId,
    pub kind: RelationshipKind,
    pub participants: Vec<RelationshipParticipant>,
    pub start_date: Option<GenealogicalDate>,
    pub end_date: Option<GenealogicalDate>,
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
    pub revision: u64,
}

impl Relationship {
    pub fn new(
        id: RelationshipId,
        kind: RelationshipKind,
        participants: Vec<RelationshipParticipant>,
        start_date: Option<GenealogicalDate>,
        end_date: Option<GenealogicalDate>,
        notes: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        let relationship = Self {
            id,
            kind,
            participants,
            start_date,
            end_date,
            notes,
            metadata: Metadata::new(),
            archived_at: None,
            archive_reason: None,
            created_at: now,
            updated_at: now,
            revision: 1,
        };
        relationship.validate()?;
        Ok(relationship)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if self.participants.len() < 2 {
            return Err(DomainError::validation(
                "une relation nécessite au moins deux participants",
            ));
        }
        if self.participants.len() > 32 {
            return Err(DomainError::validation(
                "une relation ne peut pas avoir plus de 32 participants",
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for participant in &self.participants {
            if !seen.insert(participant.person_id.clone()) {
                return Err(DomainError::validation(
                    "une personne ne peut apparaître qu'une fois dans une relation",
                ));
            }
        }

        let mut roles = BTreeMap::new();
        for participant in &self.participants {
            *roles.entry(participant.role.clone()).or_insert(0_u32) += 1;
        }
        // The typed kinds join exactly two people: every consumer (tree,
        // exports) takes "the other participant" for granted.
        if !matches!(self.kind, RelationshipKind::Other { .. }) && self.participants.len() != 2 {
            return Err(DomainError::validation(
                "cette nature de relation unit exactement deux personnes",
            ));
        }
        match &self.kind {
            RelationshipKind::ParentChild { .. } => {
                if roles.get(&RelationshipRole::Parent) != Some(&1)
                    || roles.get(&RelationshipRole::Child) != Some(&1)
                {
                    return Err(DomainError::validation(
                        "une filiation nécessite exactement un parent et un enfant",
                    ));
                }
            }
            RelationshipKind::Spousal { .. } => {
                if roles.get(&RelationshipRole::Spouse) != Some(&2) {
                    return Err(DomainError::validation(
                        "une union nécessite exactement deux conjoints",
                    ));
                }
            }
            RelationshipKind::Sibling { .. } => {
                if roles.get(&RelationshipRole::Sibling) != Some(&2) {
                    return Err(DomainError::validation(
                        "une fratrie nécessite exactement deux membres",
                    ));
                }
            }
            RelationshipKind::Other { label } => {
                validate_single_line("libellé de relation", label, 100)?;
            }
        }

        if let Some(date) = &self.start_date {
            date.validate()?;
        }
        if let Some(date) = &self.end_date {
            date.validate()?;
        }
        if let (Some(start), Some(end)) = (&self.start_date, &self.end_date)
            && start.sort_key() > end.sort_key()
        {
            return Err(DomainError::validation(
                "le début de la relation est après sa fin",
            ));
        }
        validate_optional_text("notes de relation", self.notes.as_deref())?;
        validate_optional_text("motif d'archivage", self.archive_reason.as_deref())?;
        validate_metadata(&self.metadata)
    }

    pub fn touch(&mut self, now: DateTime<Utc>) {
        self.updated_at = now;
        self.revision = self.revision.saturating_add(1);
    }

    #[must_use]
    pub fn participant(&self, person_id: &PersonId) -> Option<&RelationshipParticipant> {
        self.participants
            .iter()
            .find(|participant| &participant.person_id == person_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp")
    }

    fn id(value: &str) -> PersonId {
        PersonId::new(value).expect("id")
    }

    #[test]
    fn parent_child_requires_one_parent_and_one_child() {
        let result = Relationship::new(
            RelationshipId::new("r1").expect("id"),
            RelationshipKind::ParentChild {
                kind: ParentChildKind::Biological,
            },
            vec![
                RelationshipParticipant::new(id("p1"), RelationshipRole::Parent),
                RelationshipParticipant::new(id("p2"), RelationshipRole::Parent),
            ],
            None,
            None,
            None,
            now(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn biological_and_adoptive_links_can_coexist() {
        let biological = Relationship::new(
            RelationshipId::new("r1").expect("id"),
            RelationshipKind::ParentChild {
                kind: ParentChildKind::Biological,
            },
            vec![
                RelationshipParticipant::new(id("p1"), RelationshipRole::Parent),
                RelationshipParticipant::new(id("p2"), RelationshipRole::Child),
            ],
            None,
            None,
            None,
            now(),
        )
        .expect("valid");
        let adoptive = Relationship::new(
            RelationshipId::new("r2").expect("id"),
            RelationshipKind::ParentChild {
                kind: ParentChildKind::Adoptive,
            },
            vec![
                RelationshipParticipant::new(id("p1"), RelationshipRole::Parent),
                RelationshipParticipant::new(id("p2"), RelationshipRole::Child),
            ],
            None,
            None,
            None,
            now(),
        )
        .expect("valid");
        assert_ne!(biological.id, adoptive.id);
        assert_ne!(biological.kind, adoptive.kind);
    }

    #[test]
    fn people_cannot_relate_to_themselves() {
        let result = Relationship::new(
            RelationshipId::new("r1").expect("id"),
            RelationshipKind::Spousal {
                kind: SpousalKind::Marriage,
            },
            vec![
                RelationshipParticipant::new(id("p1"), RelationshipRole::Spouse),
                RelationshipParticipant::new(id("p1"), RelationshipRole::Spouse),
            ],
            None,
            None,
            None,
            now(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn a_date_with_an_invalid_upper_bound_is_rejected() {
        let valid = crate::CalendarDate::new(1900, None, None).expect("date");
        let result = Relationship::new(
            RelationshipId::new("r1").expect("id"),
            RelationshipKind::ParentChild {
                kind: ParentChildKind::Biological,
            },
            vec![
                RelationshipParticipant::new(id("p1"), RelationshipRole::Parent),
                RelationshipParticipant::new(id("p2"), RelationshipRole::Child),
            ],
            Some(crate::GenealogicalDate {
                from: valid,
                to: Some(crate::CalendarDate {
                    year: 0,
                    month: Some(13),
                    day: Some(40),
                }),
                qualifier: crate::DateQualifier::Between,
                original: None,
            }),
            None,
            None,
            now(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn a_person_cannot_be_their_own_parent_and_extra_participants_are_refused() {
        let own_parent = Relationship::new(
            RelationshipId::new("r1").expect("id"),
            RelationshipKind::ParentChild {
                kind: ParentChildKind::Biological,
            },
            vec![
                RelationshipParticipant::new(id("p1"), RelationshipRole::Parent),
                RelationshipParticipant::new(id("p1"), RelationshipRole::Child),
            ],
            None,
            None,
            None,
            now(),
        );
        assert!(own_parent.is_err());

        let crowded = Relationship::new(
            RelationshipId::new("r2").expect("id"),
            RelationshipKind::Spousal {
                kind: SpousalKind::Marriage,
            },
            vec![
                RelationshipParticipant::new(id("p1"), RelationshipRole::Spouse),
                RelationshipParticipant::new(id("p2"), RelationshipRole::Spouse),
                RelationshipParticipant::new(
                    id("p3"),
                    RelationshipRole::Other("témoin".to_owned()),
                ),
            ],
            None,
            None,
            None,
            now(),
        );
        assert!(crowded.is_err());
    }
}
