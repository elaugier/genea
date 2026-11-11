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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationshipView {
    pub relationship: Relationship,
    pub people: Vec<PersonSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonDetail {
    pub person: Person,
    pub events: Vec<EventView>,
    pub relationships: Vec<RelationshipView>,
    pub assertions: Vec<Assertion>,
    pub media: Vec<Media>,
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
    pub undated: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalView {
    pub proposal: Proposal,
    pub mutation: ProposedMutation,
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
