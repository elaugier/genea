use genea_domain::{Assertion, Event, Media, Person, Relationship, Sex, SubjectRef};
use genea_storage_api::Proposal;
use serde::{Deserialize, Serialize};

use crate::commands::ProposedMutation;

/// Compact person representation for lists, trees and timelines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonSummary {
    pub id: String,
    pub name: String,
    pub sex: Option<String>,
    pub birth: Option<String>,
    pub death: Option<String>,
}

impl PersonSummary {
    #[must_use]
    pub fn from_person(person: &Person) -> Self {
        Self {
            id: person.id.to_string(),
            name: person.display_name().to_owned(),
            sex: person.sex.as_ref().map(ToString::to_string),
            birth: None,
            death: None,
        }
    }

    #[must_use]
    pub fn sex_is(&self, sex: &Sex) -> bool {
        self.sex.as_deref() == Some(sex.to_string().as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventView {
    pub event: Event,
    pub participants: Vec<PersonSummary>,
    /// Participants recorded on the event but not shown (person in the
    /// trash): the view says so instead of silently listing fewer people.
    #[serde(default)]
    pub hidden_participants: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationshipView {
    pub relationship: Relationship,
    pub people: Vec<PersonSummary>,
    /// Participants not shown because their record is in the trash.
    #[serde(default)]
    pub hidden_people: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonDetail {
    pub person: Person,
    pub events: Vec<EventView>,
    pub relationships: Vec<RelationshipView>,
    pub assertions: Vec<Assertion>,
    pub media: Vec<Media>,
    /// Real number of events and relationships of the person. When larger
    /// than the lists above, the detail is truncated.
    #[serde(default)]
    pub events_total: u64,
    #[serde(default)]
    pub relationships_total: u64,
}

impl PersonDetail {
    /// Whether some events or relationships are missing from this detail.
    #[must_use]
    pub fn is_truncated(&self) -> bool {
        self.events_total > self.events.len() as u64
            || self.relationships_total > self.relationships.len() as u64
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeNode {
    pub person: PersonSummary,
    /// Generation relative to the requested root (parents are negative).
    pub generation: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeView {
    pub root: PersonSummary,
    pub nodes: Vec<TreeNode>,
    pub edges: Vec<TreeEdge>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub event: EventView,
    pub date_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineView {
    pub subject: Option<PersonSummary>,
    pub entries: Vec<TimelineEntry>,
    /// Undated events among `entries`.
    pub undated: usize,
    /// Number of events matching the request, of which `entries` may be only
    /// the earliest page.
    #[serde(default)]
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalView {
    pub proposal: Proposal,
    /// `None` when the stored payload cannot be read by this version. The
    /// proposal is still listed so it can be rejected, but never accepted.
    pub mutation: Option<ProposedMutation>,
}

impl ProposalView {
    /// Stable code of the mutation, or `unreadable` for a payload this
    /// version cannot parse.
    #[must_use]
    pub fn kind_code(&self) -> &'static str {
        self.mutation
            .as_ref()
            .map_or("unreadable", ProposedMutation::kind_code)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectDescription {
    pub kind: String,
    pub id: String,
    pub label: String,
}

impl From<&SubjectRef> for SubjectDescription {
    fn from(subject: &SubjectRef) -> Self {
        Self {
            kind: subject.kind().to_owned(),
            id: subject.id().to_owned(),
            label: format!("{}:{}", subject.kind(), subject.id()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHitView {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub snippet: String,
}
