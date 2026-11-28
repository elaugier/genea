use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::date::GenealogicalDate;
use crate::error::DomainError;
use crate::ids::{EventId, PersonId};
use crate::person::Metadata;
use crate::{validate_metadata, validate_optional_text, validate_required_text};

/// Event kinds. Custom kinds are first-class: genealogical practice is larger
/// than any fixed enumeration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Birth,
    Death,
    Marriage,
    Divorce,
    Baptism,
    Burial,
    Residence,
    Occupation,
    MilitaryService,
    Migration,
    Custom(String),
}

impl EventKind {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Birth => "birth".to_owned(),
            Self::Death => "death".to_owned(),
            Self::Marriage => "marriage".to_owned(),
            Self::Divorce => "divorce".to_owned(),
            Self::Baptism => "baptism".to_owned(),
            Self::Burial => "burial".to_owned(),
            Self::Residence => "residence".to_owned(),
            Self::Occupation => "occupation".to_owned(),
            Self::MilitaryService => "military_service".to_owned(),
            Self::Migration => "migration".to_owned(),
            Self::Custom(label) => format!("custom:{label}"),
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        Ok(match code {
            "birth" => Self::Birth,
            "death" => Self::Death,
            "marriage" => Self::Marriage,
            "divorce" => Self::Divorce,
            "baptism" => Self::Baptism,
            "burial" => Self::Burial,
            "residence" => Self::Residence,
            "occupation" => Self::Occupation,
            "military_service" => Self::MilitaryService,
            "migration" => Self::Migration,
            other if other.starts_with("custom:") => {
                Self::Custom(other.trim_start_matches("custom:").to_owned())
            }
            other => return Err(crate::error::unknown_value("event kind", other)),
        })
    }

    pub fn parse_user(value: &str) -> Result<Self, DomainError> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(DomainError::validation("event kind must not be empty"));
        }
        let normalized = trimmed.to_lowercase();
        Ok(match normalized.as_str() {
            "naissance" | "birth" | "born" => Self::Birth,
            "décès" | "deces" | "death" | "died" => Self::Death,
            "mariage" | "marriage" | "married" => Self::Marriage,
            "divorce" => Self::Divorce,
            "baptême" | "bapteme" | "baptism" => Self::Baptism,
            "sépulture" | "sepulture" | "burial" | "funeral" => Self::Burial,
            "résidence" | "residence" => Self::Residence,
            "profession" | "occupation" => Self::Occupation,
            "service militaire" | "military" | "military_service" => Self::MilitaryService,
            "migration" | "émigration" | "emigration" => Self::Migration,
            other => Self::Custom(validate_required_text("event kind", other, 100)?),
        })
    }

    #[must_use]
    pub fn label_fr(&self) -> String {
        match self {
            Self::Birth => "naissance".to_owned(),
            Self::Death => "décès".to_owned(),
            Self::Marriage => "mariage".to_owned(),
            Self::Divorce => "divorce".to_owned(),
            Self::Baptism => "baptême".to_owned(),
            Self::Burial => "sépulture".to_owned(),
            Self::Residence => "résidence".to_owned(),
            Self::Occupation => "profession".to_owned(),
            Self::MilitaryService => "service militaire".to_owned(),
            Self::Migration => "migration".to_owned(),
            Self::Custom(label) => label.clone(),
        }
    }
}

/// A place, from a simple name to a structured historical locality.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    pub locality: Option<String>,
    pub region: Option<String>,
    pub country: Option<String>,
    /// Latitude/longitude, when a source provides coordinates.
    pub coordinates: Option<(f64, f64)>,
}

impl Place {
    pub fn new(name: impl Into<String>) -> Result<Self, DomainError> {
        let name = validate_required_text("place name", &name.into(), 500)?;
        Ok(Self {
            name,
            locality: None,
            region: None,
            country: None,
            coordinates: None,
        })
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        validate_required_text("place name", &self.name, 500)?;
        if let Some((lat, lon)) = self.coordinates
            && (!(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon))
        {
            return Err(DomainError::validation("invalid place coordinates"));
        }
        for (field, value) in [
            ("locality", &self.locality),
            ("region", &self.region),
            ("country", &self.country),
        ] {
            validate_optional_text(field, value.as_deref())?;
        }
        Ok(())
    }

    #[must_use]
    pub fn display(&self) -> String {
        let mut parts = vec![self.name.clone()];
        for part in [&self.locality, &self.region, &self.country]
            .into_iter()
            .flatten()
        {
            if !part.trim().is_empty() {
                parts.push(part.clone());
            }
        }
        parts.join(", ")
    }
}

/// The role a person plays in an event. Roles are explicit because a person
/// can be a witness to their own marriage registration, for example.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParticipantRole {
    Subject,
    Spouse,
    Parent,
    Child,
    Witness,
    Officiant,
    Informant,
    Other(String),
}

impl ParticipantRole {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Subject => "subject".to_owned(),
            Self::Spouse => "spouse".to_owned(),
            Self::Parent => "parent".to_owned(),
            Self::Child => "child".to_owned(),
            Self::Witness => "witness".to_owned(),
            Self::Officiant => "officiant".to_owned(),
            Self::Informant => "informant".to_owned(),
            Self::Other(label) => format!("other:{label}"),
        }
    }

    pub fn from_code(code: &str) -> Result<Self, DomainError> {
        Ok(match code {
            "subject" => Self::Subject,
            "spouse" => Self::Spouse,
            "parent" => Self::Parent,
            "child" => Self::Child,
            "witness" => Self::Witness,
            "officiant" => Self::Officiant,
            "informant" => Self::Informant,
            other if other.starts_with("other:") => {
                Self::Other(other.trim_start_matches("other:").to_owned())
            }
            other => return Err(crate::error::unknown_value("participant role", other)),
        })
    }

    pub fn parse_user(value: &str) -> Result<Self, DomainError> {
        let value = value.trim().to_lowercase();
        Ok(match value.as_str() {
            "" | "sujet" | "subject" => Self::Subject,
            "conjoint" | "conjointe" | "spouse" => Self::Spouse,
            "père" | "pere" | "parent" => Self::Parent,
            "enfant" | "child" => Self::Child,
            "témoin" | "temoin" | "witness" => Self::Witness,
            "officiant" | "officier" => Self::Officiant,
            "informateur" | "informant" => Self::Informant,
            other => Self::Other(validate_required_text("participant role", other, 100)?),
        })
    }

    #[must_use]
    pub fn label_fr(&self) -> String {
        match self {
            Self::Subject => "sujet".to_owned(),
            Self::Spouse => "conjoint·e".to_owned(),
            Self::Parent => "parent".to_owned(),
            Self::Child => "enfant".to_owned(),
            Self::Witness => "témoin".to_owned(),
            Self::Officiant => "officiant".to_owned(),
            Self::Informant => "informateur".to_owned(),
            Self::Other(label) => label.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventParticipant {
    pub person_id: PersonId,
    pub role: ParticipantRole,
}

impl EventParticipant {
    #[must_use]
    pub fn new(person_id: PersonId, role: ParticipantRole) -> Self {
        Self { person_id, role }
    }
}

/// A genealogical event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: EventId,
    pub kind: EventKind,
    pub date: Option<GenealogicalDate>,
    pub place: Option<Place>,
    pub participants: Vec<EventParticipant>,
    pub description: Option<String>,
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
    pub revision: u32,
}

impl Event {
    pub fn new(
        id: EventId,
        kind: EventKind,
        date: Option<GenealogicalDate>,
        place: Option<Place>,
        participants: Vec<EventParticipant>,
        description: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        let event = Self {
            id,
            kind,
            date,
            place,
            participants,
            description,
            metadata: Metadata::new(),
            archived_at: None,
            archive_reason: None,
            created_at: now,
            updated_at: now,
            revision: 1,
        };
        event.validate()?;
        Ok(event)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if let Some(date) = &self.date {
            date.from.validate()?;
            if let Some(to) = &date.to {
                to.validate()?;
            }
        }
        if let Some(place) = &self.place {
            place.validate()?;
        }
        if self.participants.len() > 256 {
            return Err(DomainError::validation(
                "an event may not have more than 256 participants",
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for participant in &self.participants {
            if !seen.insert(participant.person_id.clone()) {
                return Err(DomainError::validation(
                    "a person may not appear twice in the same event",
                ));
            }
        }
        validate_optional_text("event description", self.description.as_deref())?;
        validate_optional_text("archive reason", self.archive_reason.as_deref())?;
        validate_metadata(&self.metadata)
    }

    pub fn touch(&mut self, now: DateTime<Utc>) {
        self.updated_at = now;
        self.revision = self.revision.saturating_add(1);
    }

    #[must_use]
    pub fn date_sort_key(&self) -> String {
        self.date
            .as_ref()
            .map_or_else(|| "9999-99-99".to_owned(), GenealogicalDate::sort_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp")
    }

    fn date(value: &str) -> GenealogicalDate {
        GenealogicalDate::parse(value).expect("date")
    }

    #[test]
    fn events_can_have_no_date_or_place() {
        let event = Event::new(
            EventId::new("e1").expect("id"),
            EventKind::Birth,
            None,
            None,
            vec![],
            Some("date inconnue".to_owned()),
            now(),
        )
        .expect("valid");
        assert!(event.date.is_none());
    }

    #[test]
    fn duplicate_participants_are_rejected() {
        let result = Event::new(
            EventId::new("e1").expect("id"),
            EventKind::Marriage,
            Some(date("1900")),
            None,
            vec![
                EventParticipant::new(PersonId::new("p1").expect("id"), ParticipantRole::Spouse),
                EventParticipant::new(PersonId::new("p1").expect("id"), ParticipantRole::Witness),
            ],
            None,
            now(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn custom_event_kinds_are_preserved() {
        let kind = EventKind::parse_user("naturalisation").expect("kind");
        assert_eq!(kind.code(), "custom:naturalisation");
        assert_eq!(EventKind::from_code(&kind.code()).expect("code"), kind);
    }

    #[test]
    fn dates_without_precision_sort_first() {
        let event = Event::new(
            EventId::new("e1").expect("id"),
            EventKind::Birth,
            Some(date("1900")),
            None,
            vec![],
            None,
            now(),
        )
        .expect("valid");
        assert_eq!(event.date_sort_key(), "1900-00-00");
    }
}
