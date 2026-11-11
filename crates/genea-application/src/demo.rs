//! Fictional demonstration dataset.
//!
//! Every name, place and source below is invented. The dataset exists so a
//! fresh installation can exercise the TUI, the web views, the tree renderer
//! and the proposal workflow without importing real personal data.

use chrono::Utc;
use genea_domain::{
    AssertionStatus, EventId, EventKind, EventParticipant, GenealogicalDate, MediaId, MediaKind,
    MediaTarget, NameKind, ParentChildKind, ParticipantRole, PersonId, PersonName, Place,
    RelationshipId, RelationshipKind, RelationshipParticipant, RelationshipRole, Sex, SiblingKind,
    SourceId, SourceKind, SpousalKind, SubjectRef,
};
use genea_storage_api::{Message, MessageRole};
use tracing::info;

use crate::Actor;
use crate::commands::{NewAssertion, NewEvent, NewMedia, NewPerson, NewRelationship, NewSource};
use crate::error::AppResult;
use crate::service::Application;

/// Handles on the seeded records, useful for demos, tests and CLI output.
#[derive(Debug, Clone)]
pub struct DemoData {
    pub root: PersonId,
    pub people: Vec<PersonId>,
    pub events: Vec<EventId>,
    pub relationships: Vec<RelationshipId>,
    pub sources: Vec<SourceId>,
    pub media: MediaId,
    pub conversation_id: String,
}

/// Seeds the fictional family. The caller is responsible for using an empty
/// repository; seeding twice creates duplicate people by design because the
/// application does not silently merge records.
pub async fn seed_demo(application: &Application) -> AppResult<DemoData> {
    let actor = Actor::new("demo");

    let marcel = add_person(
        application,
        &actor,
        "Marcel Verdier",
        Some(Sex::Male),
        Some("Vigneron fictif, né à Saint-Aubin-sur-Loire.".to_owned()),
    )
    .await?;
    let genevieve = add_person(
        application,
        &actor,
        "Geneviève Roux",
        Some(Sex::Female),
        None,
    )
    .await?;
    let aurelie = add_person(
        application,
        &actor,
        "Aurélie Verdier",
        Some(Sex::Female),
        Some("Point d'entrée de la démonstration.".to_owned()),
    )
    .await?;
    let bastien = add_person(
        application,
        &actor,
        "Bastien Verdier",
        Some(Sex::Male),
        None,
    )
    .await?;
    let sami = add_person(application, &actor, "Sami Haddad", Some(Sex::Male), None).await?;
    let leila = add_person(application, &actor, "Leïla Haddad", Some(Sex::Female), None).await?;
    let karim = add_person(application, &actor, "Karim Haddad", Some(Sex::Male), None).await?;
    let nour = add_person(application, &actor, "Nour Haddad", Some(Sex::Female), None).await?;
    let yanis = add_person(application, &actor, "Yanis Haddad", Some(Sex::Male), None).await?;

    let mut relationships = Vec::new();
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &marcel,
            &aurelie,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &genevieve,
            &aurelie,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &marcel,
            &bastien,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &genevieve,
            &bastien,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &leila,
            &sami,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &karim,
            &sami,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &aurelie,
            &nour,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &sami,
            &nour,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &aurelie,
            &yanis,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships.push(
        add_parent_child(
            application,
            &actor,
            &sami,
            &yanis,
            ParentChildKind::Biological,
        )
        .await?,
    );
    relationships
        .push(add_siblings(application, &actor, &aurelie, &bastien, SiblingKind::Full).await?);
    relationships.push(add_siblings(application, &actor, &nour, &yanis, SiblingKind::Full).await?);
    relationships.push(
        add_spouses(
            application,
            &actor,
            &marcel,
            &genevieve,
            SpousalKind::Marriage,
            Some("1957-06-22"),
        )
        .await?,
    );
    relationships.push(
        add_spouses(
            application,
            &actor,
            &aurelie,
            &sami,
            SpousalKind::Marriage,
            Some("1988-09-10"),
        )
        .await?,
    );

    let mut events = Vec::new();
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1932-04-12"),
            Some("Saint-Aubin-sur-Loire"),
            vec![(marcel.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1935-09-03"),
            Some("Villeneuve-des-Pins"),
            vec![(genevieve.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Marriage,
            Some("1957-06-22"),
            Some("Saint-Aubin-sur-Loire"),
            vec![
                (marcel.clone(), ParticipantRole::Spouse),
                (genevieve.clone(), ParticipantRole::Spouse),
            ],
            Some("Mariage fictif reconstitué à partir du livret de famille.".to_owned()),
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1961-02-18"),
            Some("Saint-Aubin-sur-Loire"),
            vec![(aurelie.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1965-11-07"),
            Some("Saint-Aubin-sur-Loire"),
            vec![(bastien.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1959-05-30"),
            Some("Port-de-Lune"),
            vec![(sami.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1933-08-14"),
            Some("Port-de-Lune"),
            vec![(leila.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1930-01-21"),
            Some("Port-de-Lune"),
            vec![(karim.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Marriage,
            Some("1988-09-10"),
            Some("Port-de-Lune"),
            vec![
                (aurelie.clone(), ParticipantRole::Spouse),
                (sami.clone(), ParticipantRole::Spouse),
            ],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1990-03-05"),
            Some("Port-de-Lune"),
            vec![(nour.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Birth,
            Some("1994-07-19"),
            Some("Port-de-Lune"),
            vec![(yanis.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Death,
            Some("2008-01-16"),
            Some("Saint-Aubin-sur-Loire"),
            vec![(marcel.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );
    events.push(
        add_event(
            application,
            &actor,
            EventKind::Death,
            Some("2019-12-02"),
            Some("Saint-Aubin-sur-Loire"),
            vec![(genevieve.clone(), ParticipantRole::Subject)],
            None,
        )
        .await?,
    );

    let mut sources = Vec::new();
    let birth_register = add_source(
        application,
        &actor,
        NewSource {
            kind: SourceKind::CivilRegister,
            title: "Registre des naissances, Saint-Aubin-sur-Loire, 1961".to_owned(),
            archive_reference: Some("AD-42/3E/1961/17".to_owned()),
            repository: Some("Archives fictives du Val-Clair".to_owned()),
            description: Some(
                "Registre inventé pour la démonstration ; aucune valeur documentaire.".to_owned(),
            ),
            url: None,
            consultation_notes: Some("Consulté le 12 mars 2026 (fictif).".to_owned()),
        },
    )
    .await?;
    sources.push(birth_register.clone());
    let family_book = add_source(
        application,
        &actor,
        NewSource {
            kind: SourceKind::Document,
            title: "Livret de famille Verdier–Roux".to_owned(),
            archive_reference: None,
            repository: Some("Collection familiale fictive".to_owned()),
            description: Some("Document fictif décrivant deux générations.".to_owned()),
            url: None,
            consultation_notes: None,
        },
    )
    .await?;
    sources.push(family_book.clone());
    let interview = add_source(
        application,
        &actor,
        NewSource {
            kind: SourceKind::OralTestimony,
            title: "Entretien familial avec Aurélie Verdier".to_owned(),
            archive_reference: None,
            repository: None,
            description: Some("Témoignage fictif enregistré pour la démonstration.".to_owned()),
            url: None,
            consultation_notes: Some("Entretien non enregistré ; notes manuscrites.".to_owned()),
        },
    )
    .await?;
    sources.push(interview.clone());

    let mut assertion = NewAssertion::new(
        SubjectRef::Person(aurelie.clone()),
        "Née le 18 février 1961 à Saint-Aubin-sur-Loire.",
        AssertionStatus::Documented,
    );
    assertion.source_ids = vec![birth_register];
    assertion.confidence = Some(95);
    application.create_assertion(assertion, &actor).await?;

    let mut family_assertion = NewAssertion::new(
        SubjectRef::Person(aurelie.clone()),
        "Fille de Marcel Verdier et de Geneviève Roux.",
        AssertionStatus::Documented,
    );
    family_assertion.source_ids = vec![family_book.clone()];
    application
        .create_assertion(family_assertion, &actor)
        .await?;

    let mut oral_assertion = NewAssertion::new(
        SubjectRef::Person(nour.clone()),
        "Le lien avec la famille Haddad est transmis oralement.",
        AssertionStatus::Uncertain,
    );
    oral_assertion.source_ids = vec![interview];
    oral_assertion.confidence = Some(60);
    application.create_assertion(oral_assertion, &actor).await?;

    // Deliberately contradictory note, kept as a hypothesis rather than merged.
    let mut hypothesis = NewAssertion::new(
        SubjectRef::Person(marcel.clone()),
        "Certaines notes familiales le disent né en 1931 et non en 1932.",
        AssertionStatus::Hypothetical,
    );
    hypothesis.confidence = Some(25);
    application.create_assertion(hypothesis, &actor).await?;

    let media_bytes = concat!(
        "genea — donnée de démonstration\n",
        "\n",
        "Cette note fictive est rattachée à Aurélie Verdier.\n",
        "Elle vérifie que le magasin de médias local fonctionne de bout en bout.\n",
    )
    .as_bytes()
    .to_vec();
    let media = application
        .add_media(
            NewMedia {
                kind: MediaKind::Other("note".to_owned()),
                file_name: "note-demo.txt".to_owned(),
                mime_type: "text/plain".to_owned(),
                bytes: media_bytes,
                caption: Some("Note de démonstration (fictive).".to_owned()),
                targets: vec![MediaTarget::Person(aurelie.clone())],
            },
            &actor,
        )
        .await?
        .id;

    let conversation = application
        .start_conversation("Démonstration genea")
        .await?;
    let now = Utc::now();
    application
        .append_message(&Message {
            id: format!("{}-demo-system", conversation.id),
            conversation_id: conversation.id.clone(),
            role: MessageRole::System,
            content: concat!(
                "Données de démonstration fictives. ",
                "Aucune connexion à un service externe n'est nécessaire."
            )
            .to_owned(),
            tool_calls: serde_json::Value::Null,
            tool_call_id: None,
            created_at: now,
        })
        .await?;
    application
        .append_message(&Message {
            id: format!("{}-demo-welcome", conversation.id),
            conversation_id: conversation.id.clone(),
            role: MessageRole::Assistant,
            content: concat!(
                "Bonjour ! Cette famille est entièrement fictive. ",
                "Essayez : « Cherche Aurélie », « Affiche l'arbre de Nour », ",
                "« Montre la chronologie de Marcel » ou « Crée une personne nommée Camille Test ».\n\n",
                "Toute création proposée par l'assistant reste une proposition : ",
                "elle doit être confirmée avant d'être enregistrée."
            )
            .to_owned(),
            tool_calls: serde_json::Value::Null,
            tool_call_id: None,
            created_at: now,
        })
        .await?;

    // One pending proposal so the confirmation workflow is visible immediately.
    let proposal_update = NewSource {
        kind: SourceKind::Publication,
        title: "Recensement fictif de 1975 à Saint-Aubin-sur-Loire".to_owned(),
        archive_reference: Some("REC-1975/SA".to_owned()),
        repository: None,
        description: Some("Proposition de démonstration : à confirmer ou à rejeter.".to_owned()),
        url: None,
        consultation_notes: None,
    };
    application
        .propose(
            crate::commands::ProposedMutation::CreateSource(proposal_update),
            Some(conversation.id.clone()),
            "Exemple de proposition : l'IA propose, l'humain confirme.",
            &Actor::ai("fake"),
        )
        .await?;

    let data = DemoData {
        root: aurelie.clone(),
        people: vec![
            marcel, genevieve, aurelie, bastien, sami, leila, karim, nour, yanis,
        ],
        events,
        relationships,
        sources,
        media,
        conversation_id: conversation.id,
    };
    info!(root = %data.root, "fictional demo data seeded");
    Ok(data)
}

async fn add_person(
    application: &Application,
    actor: &Actor,
    name: &str,
    sex: Option<Sex>,
    notes: Option<String>,
) -> AppResult<PersonId> {
    let command = NewPerson {
        names: vec![PersonName::new(name, NameKind::Birth, true)?],
        sex,
        notes,
    };
    Ok(application.create_person(command, actor).await?.id)
}

async fn add_event(
    application: &Application,
    actor: &Actor,
    kind: EventKind,
    date: Option<&str>,
    place: Option<&str>,
    participants: Vec<(PersonId, ParticipantRole)>,
    description: Option<String>,
) -> AppResult<EventId> {
    let mut command = NewEvent::new(kind);
    command.date = date.map(parse_date).transpose()?;
    command.place = place.map(Place::new).transpose()?;
    command.participants = participants
        .into_iter()
        .map(|(person_id, role)| EventParticipant::new(person_id, role))
        .collect();
    command.description = description;
    Ok(application.create_event(command, actor).await?.id)
}

async fn add_parent_child(
    application: &Application,
    actor: &Actor,
    parent: &PersonId,
    child: &PersonId,
    kind: ParentChildKind,
) -> AppResult<RelationshipId> {
    let command = NewRelationship {
        kind: RelationshipKind::ParentChild { kind },
        participants: vec![
            RelationshipParticipant::new(parent.clone(), RelationshipRole::Parent),
            RelationshipParticipant::new(child.clone(), RelationshipRole::Child),
        ],
        start_date: None,
        end_date: None,
        notes: None,
    };
    Ok(application.create_relationship(command, actor).await?.id)
}

async fn add_siblings(
    application: &Application,
    actor: &Actor,
    left: &PersonId,
    right: &PersonId,
    kind: SiblingKind,
) -> AppResult<RelationshipId> {
    let command = NewRelationship {
        kind: RelationshipKind::Sibling { kind },
        participants: vec![
            RelationshipParticipant::new(left.clone(), RelationshipRole::Sibling),
            RelationshipParticipant::new(right.clone(), RelationshipRole::Sibling),
        ],
        start_date: None,
        end_date: None,
        notes: None,
    };
    Ok(application.create_relationship(command, actor).await?.id)
}

async fn add_spouses(
    application: &Application,
    actor: &Actor,
    left: &PersonId,
    right: &PersonId,
    kind: SpousalKind,
    start_date: Option<&str>,
) -> AppResult<RelationshipId> {
    let command = NewRelationship {
        kind: RelationshipKind::Spousal { kind },
        participants: vec![
            RelationshipParticipant::new(left.clone(), RelationshipRole::Spouse),
            RelationshipParticipant::new(right.clone(), RelationshipRole::Spouse),
        ],
        start_date: start_date.map(parse_date).transpose()?,
        end_date: None,
        notes: None,
    };
    Ok(application.create_relationship(command, actor).await?.id)
}

async fn add_source(
    application: &Application,
    actor: &Actor,
    command: NewSource,
) -> AppResult<SourceId> {
    Ok(application.create_source(command, actor).await?.id)
}

fn parse_date(value: &str) -> AppResult<GenealogicalDate> {
    Ok(GenealogicalDate::parse(value)?)
}
