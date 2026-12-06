//! Typed tool registry exposed to models.
//!
//! Read tools return data immediately. Write tools only create proposals; no
//! tool in this module calls a mutating application service directly.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use genea_ai_api::ToolSpec;
use genea_application::commands::{
    NewAssertion, NewEvent, NewPerson, NewRelationship, NewSource, ProposedMutation,
};
use genea_application::{Actor, Application};
use genea_domain::{
    AssertionStatus, EventKind, EventParticipant, GenealogicalDate, NameKind, ParentChildKind,
    ParticipantRole, PersonId, PersonName, Place, RelationshipKind, RelationshipParticipant,
    RelationshipRole, Sex, SiblingKind, SourceKind, SpousalKind, SubjectRef,
};
use genea_storage_api::{Proposal, ProposalStatus};
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{ToolError, ToolResult};

#[derive(Debug, Clone, Serialize)]
pub struct ToolOutcome {
    pub summary: String,
    pub data: Value,
    pub proposal: Option<Proposal>,
}

impl ToolOutcome {
    #[must_use]
    pub fn read(summary: impl Into<String>, data: Value) -> Self {
        Self {
            summary: summary.into(),
            data,
            proposal: None,
        }
    }

    #[must_use]
    pub fn proposed(summary: impl Into<String>, proposal: Proposal) -> Self {
        let data = json!({
            "proposal_id": proposal.id,
            "proposal_title": proposal.title,
            "status": proposal.status,
        });
        Self {
            summary: summary.into(),
            data,
            proposal: Some(proposal),
        }
    }

    /// JSON document sent back to the model as a tool result.
    #[must_use]
    pub fn to_result_json(&self) -> Value {
        // The model needs the summary and the data (which already carry the
        // proposal id and status), not the full proposal payload.
        json!({
            "summary": self.summary,
            "data": self.data,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolTrace {
    pub name: String,
    pub arguments: Value,
    pub summary: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<ToolView>,
}

/// A view backed by a successful genealogy lookup.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolView {
    Search { query: String },
    Person { person_id: PersonId },
    Tree { person_id: PersonId, depth: u32 },
    Timeline { person_id: Option<PersonId> },
}

impl ToolView {
    pub(crate) fn from_result(tool: &str, data: &Value, arguments: &Value) -> Option<Self> {
        let id = |value: &Value| PersonId::new(value.as_str()?).ok();
        match tool {
            "person.search" if data.get("total")?.as_u64()? > 0 => Some(Self::Search {
                query: arguments.get("query")?.as_str()?.to_owned(),
            }),
            "person.get" => Some(Self::Person {
                person_id: id(data.pointer("/person/id")?)?,
            }),
            "tree.render" => Some(Self::Tree {
                person_id: id(data.pointer("/root/id")?)?,
                depth: optional_u32(arguments, "depth", 3).ok()?.clamp(1, 8),
            }),
            "timeline.render" => {
                let subject = data.pointer("/timeline/subject")?;
                let person_id = if subject.is_null() {
                    None
                } else {
                    Some(id(subject.get("id")?)?)
                };
                Some(Self::Timeline { person_id })
            }
            _ => None,
        }
    }
}

/// Context handed to a tool implementation. Tools never own services.
pub struct ToolContext<'a> {
    pub application: &'a Application,
    pub proposer: &'a Actor,
    pub conversation_id: Option<&'a str>,
}

#[async_trait]
pub trait ToolHandler: Send + Sync {
    fn spec(&self) -> &ToolSpec;

    async fn call(&self, context: &ToolContext<'_>, arguments: Value) -> ToolResult<ToolOutcome>;
}

/// Name-indexed registry. Extensions and future providers can register more
/// tools without changing the orchestrator.
#[derive(Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn ToolHandler>>,
}

impl ToolRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry containing the nine built-in genealogy tools.
    #[must_use]
    pub fn standard() -> Self {
        let mut registry = Self::new();
        for kind in BuiltinKind::ALL {
            registry.register(Arc::new(BuiltinTool::new(kind)));
        }
        registry
    }

    /// Replaces an existing tool or adds a new one.
    pub fn register(&mut self, handler: Arc<dyn ToolHandler>) -> &mut Self {
        self.tools.insert(handler.spec().name.clone(), handler);
        self
    }

    #[must_use]
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools
            .values()
            .map(|tool| tool.spec().clone())
            .collect()
    }

    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.tools.contains_key(name)
    }

    pub async fn execute(
        &self,
        name: &str,
        arguments: Value,
        context: &ToolContext<'_>,
    ) -> ToolResult<ToolOutcome> {
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| ToolError::UnknownTool(name.to_owned()))?;
        tool.call(context, arguments).await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltinKind {
    PersonSearch,
    PersonGet,
    PersonCreate,
    RelationshipCreate,
    EventCreate,
    SourceCreate,
    SourceAttach,
    TreeRender,
    TimelineRender,
}

impl BuiltinKind {
    const ALL: [Self; 9] = [
        Self::PersonSearch,
        Self::PersonGet,
        Self::PersonCreate,
        Self::RelationshipCreate,
        Self::EventCreate,
        Self::SourceCreate,
        Self::SourceAttach,
        Self::TreeRender,
        Self::TimelineRender,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::PersonSearch => "person.search",
            Self::PersonGet => "person.get",
            Self::PersonCreate => "person.create",
            Self::RelationshipCreate => "relationship.create",
            Self::EventCreate => "event.create",
            Self::SourceCreate => "source.create",
            Self::SourceAttach => "source.attach",
            Self::TreeRender => "tree.render",
            Self::TimelineRender => "timeline.render",
        }
    }
}

struct BuiltinTool {
    spec: ToolSpec,
    kind: BuiltinKind,
}

impl BuiltinTool {
    fn new(kind: BuiltinKind) -> Self {
        let spec = tool_spec(kind);
        Self { spec, kind }
    }
}

#[async_trait]
impl ToolHandler for BuiltinTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, context: &ToolContext<'_>, arguments: Value) -> ToolResult<ToolOutcome> {
        if !arguments.is_object() {
            return Err(ToolError::invalid(
                self.kind.name(),
                "les arguments doivent être un objet JSON",
            ));
        }
        match self.kind {
            BuiltinKind::PersonSearch => person_search(context, &arguments).await,
            BuiltinKind::PersonGet => person_get(context, &arguments).await,
            BuiltinKind::PersonCreate => person_create(context, &arguments).await,
            BuiltinKind::RelationshipCreate => relationship_create(context, &arguments).await,
            BuiltinKind::EventCreate => event_create(context, &arguments).await,
            BuiltinKind::SourceCreate => source_create(context, &arguments).await,
            BuiltinKind::SourceAttach => source_attach(context, &arguments).await,
            BuiltinKind::TreeRender => tree_render(context, &arguments).await,
            BuiltinKind::TimelineRender => timeline_render(context, &arguments).await,
        }
    }
}

fn tool_spec(kind: BuiltinKind) -> ToolSpec {
    let (description, parameters) = match kind {
        BuiltinKind::PersonSearch => (
            "Recherche des personnes par nom, variante ou texte. Lecture seule.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Nom ou fragment de nom recherché"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Nombre maximum de résultats (défaut 10)"}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        BuiltinKind::PersonGet => (
            "Renvoie la fiche complète d'une personne : événements, relations, assertions et médias.",
            json!({
                "type": "object",
                "properties": {
                    "person_id": {"type": "string", "description": "Identifiant opaque renvoyé par person.search"}
                },
                "required": ["person_id"],
                "additionalProperties": false
            }),
        ),
        BuiltinKind::PersonCreate => (
            "Propose la création d'une personne. Crée une proposition à confirmer, pas un enregistrement.",
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Nom principal"},
                    "sex": {"type": "string", "description": "femme, homme, intersexe ou vide"},
                    "notes": {"type": "string", "description": "Notes libres"}
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        ),
        BuiltinKind::RelationshipCreate => (
            "Propose un lien entre deux personnes. Crée une proposition à confirmer.",
            json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["parent_child", "spousal", "sibling"]},
                    "person_a": {"type": "string", "description": "Parent, conjoint ou frère/sœur"},
                    "person_b": {"type": "string", "description": "Enfant, conjoint ou frère/sœur"},
                    "detail": {"type": "string", "description": "biological/adoptive/step/foster/guardian, marriage/civil_union/partnership/informal, full/half/adoptive/step ou unknown"},
                    "start_date": {"type": "string", "description": "Date généalogique, par exemple 1957-06-22, vers 1957 ou entre 1957 et 1958"},
                    "end_date": {"type": "string", "description": "Date de fin éventuelle"},
                    "notes": {"type": "string"}
                },
                "required": ["kind", "person_a", "person_b"],
                "additionalProperties": false
            }),
        ),
        BuiltinKind::EventCreate => (
            "Propose un événement (naissance, mariage, décès...). Au moins un participant est requis, via participant_ids ou participants. Crée une proposition à confirmer.",
            json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "description": "naissance, mariage, décès, baptême, résidence, profession..."},
                    "participant_ids": {"type": "array", "items": {"type": "string"}, "description": "Identifiants des participants"},
                    "participants": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "person_id": {"type": "string"},
                                "role": {"type": "string", "description": "sujet, conjoint, parent, enfant, témoin, officiant, informateur"}
                            },
                            "required": ["person_id"]
                        },
                        "description": "Participants avec rôles explicites (prioritaire sur participant_ids)"
                    },
                    "date": {"type": "string", "description": "Date généalogique"},
                    "place": {"type": "string", "description": "Lieu"},
                    "description": {"type": "string"}
                },
                "required": ["kind"],
                "additionalProperties": false
            }),
        ),
        BuiltinKind::SourceCreate => (
            "Propose une source documentaire. Crée une proposition à confirmer.",
            json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "description": "état civil, registre paroissial, archive, document, photographie, témoignage, publication, base de données"},
                    "title": {"type": "string"},
                    "archive_reference": {"type": "string"},
                    "repository": {"type": "string"},
                    "description": {"type": "string"},
                    "url": {"type": "string"},
                    "consultation_notes": {"type": "string"}
                },
                "required": ["title"],
                "additionalProperties": false
            }),
        ),
        BuiltinKind::SourceAttach => (
            "Propose de rattacher une source à une entité, sous forme d'assertion à confirmer.",
            json!({
                "type": "object",
                "properties": {
                    "source_id": {"type": "string"},
                    "subject_kind": {"type": "string", "enum": ["person", "event", "relationship", "media"]},
                    "subject_id": {"type": "string"},
                    "proposition": {"type": "string", "description": "Ce que la source établit, en une phrase"},
                    "status": {"type": "string", "description": "documented, hypothetical, uncertain, disputed, refuted"},
                    "confidence": {"type": "integer", "minimum": 1, "maximum": 100}
                },
                "required": ["source_id", "subject_kind", "subject_id", "proposition"],
                "additionalProperties": false
            }),
        ),
        BuiltinKind::TreeRender => (
            "Construit un arbre autour d'une personne, sur plusieurs générations. Lecture seule.",
            json!({
                "type": "object",
                "properties": {
                    "person_id": {"type": "string"},
                    "name": {"type": "string", "description": "Nom utilisé si person_id est absent"},
                    "depth": {"type": "integer", "minimum": 1, "maximum": 8, "description": "Profondeur de part et d'autre (défaut 3)"}
                },
                "additionalProperties": false
            }),
        ),
        BuiltinKind::TimelineRender => (
            "Construit une chronologie, pour une personne ou pour l'ensemble des données. Lecture seule.",
            json!({
                "type": "object",
                "properties": {
                    "person_id": {"type": "string"},
                    "name": {"type": "string", "description": "Nom utilisé si person_id est absent"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "description": "Nombre maximum d'événements (défaut 100)"}
                },
                "additionalProperties": false
            }),
        ),
    };
    ToolSpec {
        name: kind.name().to_owned(),
        description: description.to_owned(),
        parameters,
    }
}

// --------------------------------------------------------------------- tools

async fn person_search(context: &ToolContext<'_>, arguments: &Value) -> ToolResult<ToolOutcome> {
    let query = required_str("person.search", arguments, "query")?;
    let limit = optional_u32(arguments, "limit", 10)?.clamp(1, 50);
    let page = context.application.search_people(&query, limit).await?;
    let people = page
        .items
        .iter()
        .map(|person| {
            json!({
                "id": person.id,
                "name": person.display_name(),
                "sex": person.sex.as_ref().map(ToString::to_string),
            })
        })
        .collect::<Vec<_>>();
    let summary = if people.is_empty() {
        format!("Aucune personne trouvée pour « {query} ».")
    } else {
        format!("{} personne(s) trouvée(s) pour « {query} ».", page.total)
    };
    Ok(ToolOutcome::read(
        summary,
        json!({"people": people, "total": page.total}),
    ))
}

async fn person_get(context: &ToolContext<'_>, arguments: &Value) -> ToolResult<ToolOutcome> {
    let id = person_id_arg(context, "person.get", arguments, "person_id").await?;
    let detail = context.application.person_detail(&id).await?;
    let summary = format!(
        "{} : {} événement(s), {} relation(s), {} assertion(s), {} média(s).",
        detail.person.display_name(),
        detail.events.len(),
        detail.relationships.len(),
        detail.assertions.len(),
        detail.media.len()
    );
    context
        .application
        .ui()
        .request_view("person", Some(id.to_string()));
    Ok(ToolOutcome::read(
        summary,
        json!({
            "person": detail.person,
            "events": detail.events,
            "relationships": detail.relationships,
            "assertions": detail.assertions,
            "media": detail.media,
        }),
    ))
}

async fn person_create(context: &ToolContext<'_>, arguments: &Value) -> ToolResult<ToolOutcome> {
    let name = required_str("person.create", arguments, "name")?;
    let sex = match optional_str(arguments, "sex")? {
        Some(value) => Sex::parse_user(&value)?,
        None => None,
    };
    let notes = optional_str(arguments, "notes")?;
    let command = NewPerson {
        names: vec![PersonName::new(name, NameKind::Birth, true)?],
        sex,
        notes,
    };
    propose(
        context,
        ProposedMutation::CreatePerson(command),
        "Création de personne proposée par l'assistant ; confirmation humaine requise.",
    )
    .await
}

async fn relationship_create(
    context: &ToolContext<'_>,
    arguments: &Value,
) -> ToolResult<ToolOutcome> {
    let kind = required_str("relationship.create", arguments, "kind")?;
    let person_a = person_id_arg(context, "relationship.create", arguments, "person_a").await?;
    let person_b = person_id_arg(context, "relationship.create", arguments, "person_b").await?;
    let detail = optional_str(arguments, "detail")?;
    let notes = optional_str(arguments, "notes")?;
    let start_date = optional_date(arguments, "start_date")?;
    let end_date = optional_date(arguments, "end_date")?;

    let (relationship_kind, role_a, role_b) = match kind.trim().to_lowercase().as_str() {
        "parent_child" | "parent-child" | "filiation" => (
            RelationshipKind::ParentChild {
                kind: parse_parent_child(detail.as_deref()),
            },
            RelationshipRole::Parent,
            RelationshipRole::Child,
        ),
        "spousal" | "union" | "couple" => (
            RelationshipKind::Spousal {
                kind: parse_spousal(detail.as_deref()),
            },
            RelationshipRole::Spouse,
            RelationshipRole::Spouse,
        ),
        "sibling" | "fratrie" => (
            RelationshipKind::Sibling {
                kind: parse_sibling(detail.as_deref()),
            },
            RelationshipRole::Sibling,
            RelationshipRole::Sibling,
        ),
        other => {
            return Err(ToolError::invalid(
                "relationship.create",
                format!("type de relation inconnu : {other}"),
            ));
        }
    };

    let command = NewRelationship {
        kind: relationship_kind,
        participants: vec![
            RelationshipParticipant::new(person_a, role_a),
            RelationshipParticipant::new(person_b, role_b),
        ],
        start_date,
        end_date,
        notes,
    };
    propose(
        context,
        ProposedMutation::CreateRelationship(command),
        "Relation proposée par l'assistant ; confirmation humaine requise.",
    )
    .await
}

async fn event_create(context: &ToolContext<'_>, arguments: &Value) -> ToolResult<ToolOutcome> {
    let kind_text = required_str("event.create", arguments, "kind")?;
    let kind = EventKind::parse_user(&kind_text)?;
    let date = optional_date(arguments, "date")?;
    let place = optional_str(arguments, "place")?
        .map(Place::new)
        .transpose()?;
    let description = optional_str(arguments, "description")?;

    let explicit = arguments
        .get("participants")
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let participants = if let Some(items) = explicit {
        if items.is_empty() {
            return Err(ToolError::invalid(
                "event.create",
                "la liste participants est vide",
            ));
        }
        let mut participants = Vec::with_capacity(items.len());
        for item in items {
            let id = person_id_arg(context, "event.create", item, "person_id").await?;
            let role = match item.get("role").and_then(Value::as_str) {
                Some(role) => ParticipantRole::parse_user(role)?,
                None => ParticipantRole::Subject,
            };
            participants.push(EventParticipant::new(id, role));
        }
        participants
    } else {
        let ids = arguments
            .get("participant_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ToolError::invalid("event.create", "participant_ids ou participants est requis")
            })?;
        if ids.is_empty() {
            return Err(ToolError::invalid(
                "event.create",
                "participant_ids est vide",
            ));
        }
        let couple = matches!(kind, EventKind::Marriage | EventKind::Divorce);
        let mut participants = Vec::with_capacity(ids.len());
        for (index, value) in ids.iter().enumerate() {
            let raw = value.as_str().ok_or_else(|| {
                ToolError::invalid("event.create", "participant_ids doit contenir des chaînes")
            })?;
            let role = if couple && index < 2 {
                ParticipantRole::Spouse
            } else {
                ParticipantRole::Subject
            };
            let id = resolve_person_reference(context, PersonId::new(raw)?).await?;
            participants.push(EventParticipant::new(id, role));
        }
        participants
    };

    let command = NewEvent {
        kind,
        date,
        place,
        participants,
        description,
    };
    propose(
        context,
        ProposedMutation::CreateEvent(command),
        "Événement proposé par l'assistant ; confirmation humaine requise.",
    )
    .await
}

async fn source_create(context: &ToolContext<'_>, arguments: &Value) -> ToolResult<ToolOutcome> {
    let title = required_str("source.create", arguments, "title")?;
    let kind_text = optional_str(arguments, "kind")?;
    let kind = match kind_text {
        Some(value) => SourceKind::parse_user(&value)?,
        None => SourceKind::Document,
    };
    let command = NewSource {
        kind,
        title,
        archive_reference: optional_str(arguments, "archive_reference")?,
        repository: optional_str(arguments, "repository")?,
        description: optional_str(arguments, "description")?,
        url: optional_str(arguments, "url")?,
        consultation_notes: optional_str(arguments, "consultation_notes")?,
    };
    propose(
        context,
        ProposedMutation::CreateSource(command),
        "Source proposée par l'assistant ; confirmation humaine requise.",
    )
    .await
}

async fn source_attach(context: &ToolContext<'_>, arguments: &Value) -> ToolResult<ToolOutcome> {
    let source_id =
        genea_domain::SourceId::new(required_str("source.attach", arguments, "source_id")?)?;
    let subject_kind = required_str("source.attach", arguments, "subject_kind")?;
    let subject_id = required_str("source.attach", arguments, "subject_id")?;
    let subject = match SubjectRef::from_parts(&subject_kind, &subject_id)? {
        SubjectRef::Person(id) => SubjectRef::Person(resolve_person_reference(context, id).await?),
        subject => subject,
    };
    let proposition = required_str("source.attach", arguments, "proposition")?;
    let status = match optional_str(arguments, "status")? {
        Some(value) => AssertionStatus::parse_user(&value)?,
        None => AssertionStatus::Uncertain,
    };
    let confidence = match arguments.get("confidence") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|value| u8::try_from(value).ok())
                .filter(|value| (1..=100).contains(value))
                .ok_or_else(|| {
                    ToolError::invalid("source.attach", "confidence doit être un entier de 1 à 100")
                })?,
        ),
    };

    if context
        .application
        .repository()
        .get_source(&source_id)
        .await?
        .is_none()
    {
        return Err(ToolError::NotFound(format!(
            "source introuvable : {source_id}"
        )));
    }

    let command = NewAssertion {
        subject,
        proposition,
        status,
        source_ids: vec![source_id],
        author: Some(context.proposer.as_str().to_owned()),
        confidence,
    };
    propose(
        context,
        ProposedMutation::CreateAssertion(command),
        "Rattachement de source proposé par l'assistant ; confirmation humaine requise.",
    )
    .await
}

async fn tree_render(context: &ToolContext<'_>, arguments: &Value) -> ToolResult<ToolOutcome> {
    let id = resolve_person(context, arguments, "tree.render").await?;
    let depth = optional_u32(arguments, "depth", 3)?.clamp(1, 8);
    let tree = context.application.tree(&id, depth).await?;
    let summary = format!(
        "Arbre de {} : {} personne(s), {} lien(s){}.",
        tree.root.name,
        tree.nodes.len(),
        tree.edges.len(),
        if tree.truncated { " (tronqué)" } else { "" }
    );
    context
        .application
        .ui()
        .request_view("tree", Some(id.to_string()));
    Ok(ToolOutcome::read(
        summary,
        json!({
            "root": tree.root,
            "nodes": tree.nodes,
            "edges": tree.edges,
            "truncated": tree.truncated,
            "people": tree.nodes.iter().map(|node| json!({
                "id": node.person.id,
                "name": node.person.name,
                "generation": node.generation,
            })).collect::<Vec<_>>(),
        }),
    ))
}

async fn timeline_render(context: &ToolContext<'_>, arguments: &Value) -> ToolResult<ToolOutcome> {
    let person = if arguments.get("person_id").is_some() || arguments.get("name").is_some() {
        Some(resolve_person(context, arguments, "timeline.render").await?)
    } else {
        None
    };
    let limit = optional_u32(arguments, "limit", 100)?.clamp(1, 1000);
    let timeline = context.application.timeline(person.as_ref(), limit).await?;
    let summary = if let Some(subject) = &timeline.subject {
        format!(
            "Chronologie de {} : {} événement(s), dont {} sans date.",
            subject.name,
            timeline.entries.len(),
            timeline.undated
        )
    } else {
        format!(
            "Chronologie générale : {} événement(s), dont {} sans date.",
            timeline.entries.len(),
            timeline.undated
        )
    };
    context
        .application
        .ui()
        .request_view("timeline", person.as_ref().map(ToString::to_string));
    Ok(ToolOutcome::read(summary, json!({"timeline": timeline})))
}

// ------------------------------------------------------------------- helpers

async fn propose(
    context: &ToolContext<'_>,
    mutation: ProposedMutation,
    rationale: &str,
) -> ToolResult<ToolOutcome> {
    let title = mutation.title_fr();
    let proposal = context
        .application
        .propose(
            mutation,
            context.conversation_id.map(str::to_owned),
            rationale,
            context.proposer,
        )
        .await?;
    Ok(ToolOutcome::proposed(
        format!("Proposition « {title} » créée ; elle attend une confirmation humaine."),
        proposal,
    ))
}

async fn resolve_person(
    context: &ToolContext<'_>,
    arguments: &Value,
    tool: &str,
) -> ToolResult<PersonId> {
    if let Some(raw) = optional_str(arguments, "person_id")? {
        return resolve_person_reference(context, PersonId::new(raw)?).await;
    }
    if let Some(name) = optional_str(arguments, "name")? {
        if name.trim().is_empty() {
            return Err(ToolError::invalid(tool, "le nom est vide"));
        }
        return context
            .application
            .find_person_by_name(&name)
            .await?
            .map(|person| person.id)
            .ok_or_else(|| {
                ToolError::NotFound(format!("aucune personne ne correspond à « {name} »"))
            });
    }
    Err(ToolError::invalid(
        tool,
        "person_id ou name est requis pour identifier la personne",
    ))
}

async fn person_id_arg(
    context: &ToolContext<'_>,
    tool: &str,
    arguments: &Value,
    field: &str,
) -> ToolResult<PersonId> {
    let raw = required_str(tool, arguments, field)?;
    resolve_person_reference(context, PersonId::new(raw)?).await
}

async fn resolve_person_reference(context: &ToolContext<'_>, id: PersonId) -> ToolResult<PersonId> {
    if context.application.get_person(&id).await?.is_some() {
        return Ok(id);
    }

    if let Some(conversation) = context.conversation_id
        && let Some((status, person)) = context
            .application
            .conversation_person_proposal(conversation, id.as_str())
            .await?
    {
        if let Some(person) = person {
            return Ok(person);
        }
        let explanation = match status {
            ProposalStatus::Pending | ProposalStatus::Applying => {
                "la proposition de création attend une décision dans Genea (/accepter dans le terminal ou le bouton Accepter dans le navigateur). Demande à l’utilisateur de l’accepter, puis reprends au prochain message"
            }
            ProposalStatus::Accepted => {
                "la proposition a été acceptée, mais aucune fiche active unique n’a pu être rattachée. Recherche la personne avec person.search avant de poursuivre"
            }
            ProposalStatus::Rejected | ProposalStatus::Failed => {
                "la proposition de création n’a pas abouti. Recherche la personne avec person.search avant de poursuivre"
            }
        };
        return Err(ToolError::NotFound(format!("{id} : {explanation}")));
    }

    Err(ToolError::NotFound(format!(
        "aucune personne active avec l’identifiant {id}. Recherche son nom avec person.search et utilise l’identifiant de la fiche trouvée"
    )))
}

fn required_str(tool: &str, arguments: &Value, field: &str) -> ToolResult<String> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ToolError::invalid(tool, format!("le champ « {field} » est requis")))
}

fn optional_str(arguments: &Value, field: &str) -> ToolResult<Option<String>> {
    match arguments.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if value.trim().is_empty() => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.trim().to_owned())),
        Some(_) => Err(ToolError::invalid(
            "arguments",
            format!("le champ « {field} » doit être une chaîne"),
        )),
    }
}

fn optional_u32(arguments: &Value, field: &str, default: u32) -> ToolResult<u32> {
    match arguments.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| {
                ToolError::invalid(
                    "arguments",
                    format!("le champ « {field} » doit être un entier positif"),
                )
            }),
    }
}

fn optional_date(arguments: &Value, field: &str) -> ToolResult<Option<GenealogicalDate>> {
    optional_str(arguments, field)?
        .map(|value| GenealogicalDate::parse(&value).map_err(ToolError::from))
        .transpose()
}

fn parse_parent_child(value: Option<&str>) -> ParentChildKind {
    match value.unwrap_or("biological").trim().to_lowercase().as_str() {
        "adoptive" | "adoption" => ParentChildKind::Adoptive,
        "step" | "belle_filiation" => ParentChildKind::Step,
        "foster" | "accueil" => ParentChildKind::Foster,
        "guardian" | "tutelle" => ParentChildKind::Guardian,
        "unknown" | "inconnu" => ParentChildKind::Unknown,
        "biological" | "biologique" | "" => ParentChildKind::Biological,
        other => ParentChildKind::Other(other.to_owned()),
    }
}

fn parse_spousal(value: Option<&str>) -> SpousalKind {
    match value.unwrap_or("marriage").trim().to_lowercase().as_str() {
        "civil_union" | "union_civile" => SpousalKind::CivilUnion,
        "partnership" | "partenariat" => SpousalKind::Partnership,
        "informal" | "union_libre" => SpousalKind::Informal,
        "unknown" | "inconnu" => SpousalKind::Unknown,
        "marriage" | "mariage" | "" => SpousalKind::Marriage,
        other => SpousalKind::Other(other.to_owned()),
    }
}

fn parse_sibling(value: Option<&str>) -> SiblingKind {
    match value.unwrap_or("unknown").trim().to_lowercase().as_str() {
        "full" | "germains" => SiblingKind::Full,
        "half" | "demi" => SiblingKind::Half,
        "adoptive" | "adoptif" => SiblingKind::Adoptive,
        "step" | "belle_fratrie" => SiblingKind::Step,
        "unknown" | "inconnu" | "" => SiblingKind::Unknown,
        other => SiblingKind::Other(other.to_owned()),
    }
}
