use genea_domain::{
    AssertionStatus, EventKind, EventParticipant, GenealogicalDate, MediaKind, MediaTarget,
    NameKind, PersonName, Place, RelationshipKind, RelationshipParticipant, Sex, SourceKind,
    SubjectRef,
};
use serde::{Deserialize, Serialize};

use crate::error::AppResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPerson {
    pub names: Vec<PersonName>,
    pub sex: Option<Sex>,
    pub notes: Option<String>,
}

impl NewPerson {
    pub fn simple(name: impl Into<String>) -> AppResult<Self> {
        Ok(Self {
            names: vec![PersonName::new(name, NameKind::Birth, true)?],
            sex: None,
            notes: None,
        })
    }

    #[must_use]
    pub fn with_sex(mut self, sex: Option<Sex>) -> Self {
        self.sex = sex;
        self
    }

    #[must_use]
    pub fn with_notes(mut self, notes: Option<String>) -> Self {
        self.notes = notes;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEvent {
    pub kind: EventKind,
    pub date: Option<GenealogicalDate>,
    pub place: Option<Place>,
    pub participants: Vec<EventParticipant>,
    pub description: Option<String>,
}

impl NewEvent {
    #[must_use]
    pub fn new(kind: EventKind) -> Self {
        Self {
            kind,
            date: None,
            place: None,
            participants: Vec::new(),
            description: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewRelationship {
    pub kind: RelationshipKind,
    pub participants: Vec<RelationshipParticipant>,
    pub start_date: Option<GenealogicalDate>,
    pub end_date: Option<GenealogicalDate>,
    pub notes: Option<String>,
}

impl NewRelationship {
    #[must_use]
    pub fn new(kind: RelationshipKind) -> Self {
        Self {
            kind,
            participants: Vec::new(),
            start_date: None,
            end_date: None,
            notes: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSource {
    pub kind: SourceKind,
    pub title: String,
    pub archive_reference: Option<String>,
    pub repository: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub consultation_notes: Option<String>,
}

impl NewSource {
    #[must_use]
    pub fn new(kind: SourceKind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            archive_reference: None,
            repository: None,
            description: None,
            url: None,
            consultation_notes: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAssertion {
    pub subject: SubjectRef,
    pub proposition: String,
    pub status: AssertionStatus,
    pub source_ids: Vec<genea_domain::SourceId>,
    pub author: Option<String>,
    pub confidence: Option<u8>,
}

impl NewAssertion {
    #[must_use]
    pub fn new(
        subject: SubjectRef,
        proposition: impl Into<String>,
        status: AssertionStatus,
    ) -> Self {
        Self {
            subject,
            proposition: proposition.into(),
            status,
            source_ids: Vec::new(),
            author: None,
            confidence: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewMedia {
    pub kind: MediaKind,
    pub file_name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub caption: Option<String>,
    pub targets: Vec<MediaTarget>,
}

/// Reference to bytes already staged in the media store. The proposal contains
/// metadata and a content hash, never the bytes themselves; acceptance verifies
/// the hash again before recording the media metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedMedia {
    pub kind: MediaKind,
    pub file_name: String,
    pub mime_type: String,
    pub storage_key: String,
    pub content_hash: String,
    pub byte_size: u64,
    pub caption: Option<String>,
    pub targets: Vec<MediaTarget>,
}

/// A mutation proposed by the AI (or an extension) and subject to explicit
/// human confirmation before it reaches application services.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "command", rename_all = "snake_case")]
pub enum ProposedMutation {
    CreatePerson(NewPerson),
    CreateRelationship(NewRelationship),
    CreateEvent(NewEvent),
    CreateSource(NewSource),
    CreateAssertion(NewAssertion),
    CreateMedia(StagedMedia),
}

impl ProposedMutation {
    #[must_use]
    pub fn title_fr(&self) -> String {
        match self {
            Self::CreatePerson(command) => format!(
                "Créer la personne « {} »",
                command
                    .names
                    .first()
                    .map_or("(sans nom)", |name| name.value.as_str())
            ),
            Self::CreateRelationship(command) => {
                format!("Créer une relation : {}", command.kind.label_fr())
            }
            Self::CreateEvent(command) => {
                format!("Créer un événement : {}", command.kind.label_fr())
            }
            Self::CreateSource(command) => {
                format!("Créer la source « {} »", command.title)
            }
            Self::CreateAssertion(command) => {
                format!(
                    "Créer une assertion : {}",
                    truncate(&command.proposition, 80)
                )
            }
            Self::CreateMedia(command) => {
                format!("Associer le média « {} »", command.file_name)
            }
        }
    }

    #[must_use]
    pub fn kind_code(&self) -> &'static str {
        match self {
            Self::CreatePerson(_) => "create_person",
            Self::CreateRelationship(_) => "create_relationship",
            Self::CreateEvent(_) => "create_event",
            Self::CreateSource(_) => "create_source",
            Self::CreateAssertion(_) => "create_assertion",
            Self::CreateMedia(_) => "create_media",
        }
    }
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_owned();
    }
    let mut result = value.chars().take(max).collect::<String>();
    result.push('…');
    result
}
