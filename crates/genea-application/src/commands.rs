use genea_domain::{
    AssertionStatus, EntityKind, EventKind, EventParticipant, GenealogicalDate, MediaKind,
    MediaTarget, NameKind, PersonName, Place, RelationshipKind, RelationshipParticipant, Sex,
    SourceKind, SubjectRef,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdatePerson {
    pub id: genea_domain::PersonId,
    pub expected_revision: u32,
    pub changes: NewPerson,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletePerson {
    pub id: genea_domain::PersonId,
    pub expected_revision: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateEvent {
    pub id: genea_domain::EventId,
    pub expected_revision: u32,
    pub changes: NewEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateRelationship {
    pub id: genea_domain::RelationshipId,
    pub expected_revision: u32,
    pub changes: NewRelationship,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSource {
    pub id: genea_domain::SourceId,
    pub expected_revision: u32,
    pub changes: NewSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAssertion {
    pub id: genea_domain::AssertionId,
    pub expected_revision: u32,
    pub changes: NewAssertion,
}

/// Mutable metadata of a media record. Bytes, hash, MIME type and storage key
/// are immutable: changing the content means proposing a new media object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaMetadataChange {
    pub kind: MediaKind,
    pub file_name: String,
    pub caption: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateMedia {
    pub id: genea_domain::MediaId,
    pub expected_revision: u32,
    pub changes: MediaMetadataChange,
}

/// Logical deletion. The row is retained with its dependencies intact, hidden
/// from normal views, and can be restored until an explicit purge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntity {
    pub kind: EntityKind,
    pub id: String,
    pub expected_revision: u32,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreEntity {
    pub kind: EntityKind,
    pub id: String,
    pub expected_revision: u32,
}

/// Irreversible physical deletion of an already archived entity. Direct
/// callers pass the confirmation word typed by the human. When the purge is a
/// proposal, the stored `confirmation` is never trusted: the approver must
/// type the word again at acceptance (`Application::accept_proposal_confirmed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeEntity {
    pub kind: EntityKind,
    pub id: String,
    pub expected_revision: u32,
    #[serde(default)]
    pub confirmation: String,
}

/// Word a human must type to confirm a physical purge.
pub const PURGE_CONFIRMATION: &str = "PURGER";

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
    UpdatePerson(UpdatePerson),
    UpdateEvent(UpdateEvent),
    UpdateRelationship(UpdateRelationship),
    UpdateSource(UpdateSource),
    UpdateAssertion(UpdateAssertion),
    UpdateMedia(UpdateMedia),
    ArchiveEntity(ArchiveEntity),
    RestoreEntity(RestoreEntity),
    PurgeEntity(PurgeEntity),
    /// Pre-archive compatibility alias. Accepting it archives the person; it
    /// no longer performs a hard database deletion.
    DeletePerson(DeletePerson),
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
            Self::UpdatePerson(command) => format!(
                "Modifier la personne « {} »",
                command
                    .changes
                    .names
                    .first()
                    .map_or(command.id.as_str(), |name| name.value.as_str())
            ),
            Self::UpdateEvent(command) => {
                format!("Modifier l’événement {}", command.id)
            }
            Self::UpdateRelationship(command) => {
                format!("Modifier la relation {}", command.id)
            }
            Self::UpdateSource(command) => {
                format!("Modifier la source « {} »", command.changes.title)
            }
            Self::UpdateAssertion(command) => {
                format!("Modifier l’assertion {}", command.id)
            }
            Self::UpdateMedia(command) => {
                format!("Modifier le média « {} »", command.changes.file_name)
            }
            Self::ArchiveEntity(command) => {
                format!("Archiver {} {}", command.kind, command.id)
            }
            Self::RestoreEntity(command) => {
                format!("Restaurer {} {}", command.kind, command.id)
            }
            Self::PurgeEntity(command) => {
                format!("Purger définitivement {} {}", command.kind, command.id)
            }
            Self::DeletePerson(command) => {
                format!("Archiver la personne {}", command.id)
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
            Self::UpdatePerson(_) => "update_person",
            Self::UpdateEvent(_) => "update_event",
            Self::UpdateRelationship(_) => "update_relationship",
            Self::UpdateSource(_) => "update_source",
            Self::UpdateAssertion(_) => "update_assertion",
            Self::UpdateMedia(_) => "update_media",
            Self::ArchiveEntity(_) => "archive_entity",
            Self::RestoreEntity(_) => "restore_entity",
            Self::PurgeEntity(_) => "purge_entity",
            Self::DeletePerson(_) => "delete_person",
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
