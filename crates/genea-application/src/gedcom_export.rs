//! Minimal GEDCOM 5.5.1 export.
//!
//! Scope mirrors the import subset: `INDI` (`NAME`, `SEX`, `NOTE`, personal
//! events), `FAM` (`HUSB`/`WIFE`, `CHIL` with `PEDI`, `MARR`/`DIV`), `SOUR`
//! notices and citations. Everything without a GEDCOM counterpart (media,
//! sibling and generic relationships, name kinds, assertion statuses) is
//! reported as a warning instead of being silently dropped.
//!
//! Identifiers reuse the `gedcom.xref` metadata left by the import when
//! present, so a re-import of an exported file keeps stable identifiers.

use std::collections::{BTreeMap, BTreeSet};

use genea_domain::{
    DateQualifier, Event, EventId, EventKind, GenealogicalDate, Metadata, ParentChildKind,
    ParticipantRole, PersonId, RelationshipId, RelationshipKind, RelationshipRole, Sex,
};

use crate::service::ExportBundle;

/// Outcome of [`export`]: the GEDCOM text plus non-fatal warnings.
#[derive(Debug)]
pub struct GedcomExport {
    pub text: String,
    pub warnings: Vec<String>,
}

/// A `FAM` record under construction.
struct Family {
    xref: String,
    spouses: Vec<PersonId>,
    /// Child plus the GEDCOM `PEDI` qualifier, when representable.
    children: Vec<(PersonId, Option<&'static str>)>,
}

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

/// Where an [`EventKind`] is written.
enum Placement {
    /// Subordinate tag of an `INDI` record.
    Individual(&'static str),
    /// Subordinate tag of a `FAM` record.
    Family(&'static str),
    /// `EVEN` with a `TYPE` payload; exported under each subject's `INDI`.
    Generic(String),
}

fn placement(kind: &EventKind) -> Placement {
    match kind {
        EventKind::Birth => Placement::Individual("BIRT"),
        EventKind::Death => Placement::Individual("DEAT"),
        EventKind::Baptism => Placement::Individual("BAPM"),
        EventKind::Burial => Placement::Individual("BURI"),
        EventKind::Residence => Placement::Individual("RESI"),
        EventKind::Occupation => Placement::Individual("OCCU"),
        EventKind::Migration => Placement::Individual("EMIG"),
        EventKind::Marriage => Placement::Family("MARR"),
        EventKind::Divorce => Placement::Family("DIV"),
        EventKind::MilitaryService => Placement::Generic("military_service".to_owned()),
        EventKind::Custom(label) => Placement::Generic(label.clone()),
    }
}

// -------------------------------------------------------------------- helpers

/// Escapes a literal `@` as `@@` (GEDCOM 5.5.1 rule for data values) and
/// flattens line breaks and NUL: a value is written on one physical line, so a
/// raw line break would otherwise start a forged record.
fn escape(value: &str) -> String {
    value.replace(['\n', '\r', '\0'], " ").replace('@', "@@")
}

/// Splits a value into a first line and continuation lines.
fn note_lines(value: &str) -> Vec<&str> {
    if value.trim().is_empty() {
        return Vec::new();
    }
    value.lines().collect()
}

fn format_calendar(date: genea_domain::CalendarDate) -> String {
    let mut tokens = Vec::new();
    if let Some(day) = date.day {
        tokens.push(format!("{day:02}"));
    }
    if let Some(month) = date.month
        && let Some(token) = MONTHS.get(usize::from(month) - 1)
    {
        tokens.push((*token).to_owned());
    }
    tokens.push(date.year.to_string());
    tokens.join(" ")
}

/// Renders a date in the GEDCOM subset understood by the importer. Original
/// source wording wins over a mechanical reconstruction, but only when the
/// importer can read it back — otherwise the structured date is rendered in
/// the standard form, with its qualifier.
pub fn format_gedcom_date(date: &GenealogicalDate) -> String {
    if let Some(original) = &date.original
        && !original.trim().is_empty()
    {
        let trimmed = original.trim();
        if crate::gedcom::parse_gedcom_date(trimmed).is_some() {
            return trimmed.to_owned();
        }
    }
    let prefix = match date.qualifier {
        DateQualifier::About => "ABT ",
        DateQualifier::Before => "BEF ",
        DateQualifier::After => "AFT ",
        _ => "",
    };
    let from = format_calendar(date.from);
    match date.to {
        Some(to) if date.qualifier == DateQualifier::Between => {
            format!("BET {from} AND {}", format_calendar(to))
        }
        _ => format!("{prefix}{from}"),
    }
}

/// Allocates a stable, unique and collision-free xref.
fn allocate_xref(candidate: String, used: &BTreeSet<String>) -> String {
    if !used.contains(&candidate) {
        return candidate;
    }
    let mut suffix = 1;
    loop {
        suffix += 1;
        let next = format!("{candidate}{suffix}");
        if !used.contains(&next) {
            return next;
        }
    }
}

/// Reuses `gedcom.xref` metadata when present and well-formed.
fn imported_xref(metadata: &Metadata) -> Option<String> {
    metadata
        .get("gedcom.xref")
        .map(|value| value.trim_matches('@').to_owned())
        .filter(|value| {
            !value.is_empty()
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

/// `1 TAG / 2 DATE / 2 PLAC / 3 DATE / 2 TYPE / 2 NOTE (+CONT) / 2 SOUR`.
fn write_event_lines(lines: &mut Vec<String>, tag: &str, event: &Event, sources: &[String]) {
    lines.push(format!("1 {tag}"));
    if let Some(date) = &event.date {
        lines.push(format!("2 DATE {}", format_gedcom_date(date)));
    }
    if let Some(place) = &event.place {
        lines.push(format!("2 PLAC {}", escape(&place.name)));
    }
    for xref in sources {
        lines.push(format!("2 SOUR @{xref}@"));
    }
    if let Some(description) = &event.description {
        for (position, line) in note_lines(description).into_iter().enumerate() {
            if position == 0 {
                lines.push(format!("2 NOTE {}", escape(line)));
            } else {
                lines.push(format!("3 CONT {}", escape(line)));
            }
        }
    }
}

fn write_note_lines(lines: &mut Vec<String>, value: &str) {
    for (position, line) in note_lines(value).into_iter().enumerate() {
        if position == 0 {
            lines.push(format!("1 NOTE {}", escape(line)));
        } else {
            lines.push(format!("2 CONT {}", escape(line)));
        }
    }
}

// -------------------------------------------------------------------- export

/// Renders an [`ExportBundle`] as GEDCOM text. Pure: no storage, no clock.
pub fn export(bundle: &ExportBundle) -> GedcomExport {
    let mut warnings = Vec::new();
    let mut lines: Vec<String> = Vec::new();

    // ----- xref allocation ----------------------------------------------------
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut person_xref: BTreeMap<PersonId, String> = BTreeMap::new();
    for (index, person) in bundle.people.iter().enumerate() {
        let candidate =
            imported_xref(&person.metadata).unwrap_or_else(|| format!("I{}", index + 1));
        let xref = allocate_xref(candidate, &used);
        person_xref.insert(person.id.clone(), xref.clone());
        used.insert(xref);
    }
    let mut source_xref: BTreeMap<genea_domain::SourceId, String> = BTreeMap::new();
    for (index, source) in bundle.sources.iter().enumerate() {
        let candidate =
            imported_xref(&source.metadata).unwrap_or_else(|| format!("S{}", index + 1));
        let xref = allocate_xref(candidate, &used);
        source_xref.insert(source.id.clone(), xref.clone());
        used.insert(xref);
    }

    // ----- families -------------------------------------------------------------
    let mut families: Vec<Family> = Vec::new();
    for relationship in &bundle.relationships {
        if !matches!(relationship.kind, RelationshipKind::Spousal { .. }) {
            continue;
        }
        let spouses: Vec<PersonId> = relationship
            .participants
            .iter()
            .filter(|p| matches!(p.role, RelationshipRole::Spouse))
            .map(|p| p.person_id.clone())
            .collect();
        if spouses.len() != 2 {
            warnings.push(format!(
                "relation conjugale {} ignorée : deux conjoints attendus",
                relationship.id
            ));
            continue;
        }
        if families
            .iter()
            .any(|f| spouses.iter().all(|s| f.spouses.contains(s)))
        {
            continue;
        }
        // Reserved like person and source xrefs: an imported person may
        // already be called `F1`.
        let xref = allocate_xref(format!("F{}", families.len() + 1), &used);
        used.insert(xref.clone());
        families.push(Family {
            xref,
            spouses,
            children: Vec::new(),
        });
    }
    for relationship in &bundle.relationships {
        let RelationshipKind::ParentChild { kind } = &relationship.kind else {
            continue;
        };
        let parents: Vec<PersonId> = relationship
            .participants
            .iter()
            .filter(|p| matches!(p.role, RelationshipRole::Parent))
            .map(|p| p.person_id.clone())
            .collect();
        let children: Vec<PersonId> = relationship
            .participants
            .iter()
            .filter(|p| matches!(p.role, RelationshipRole::Child))
            .map(|p| p.person_id.clone())
            .collect();
        if parents.len() != 1 || children.len() != 1 {
            warnings.push(format!(
                "filiation {} ignorée : un parent et un enfant attendus",
                relationship.id
            ));
            continue;
        }
        let pedi = match kind {
            ParentChildKind::Adoptive => Some("adopted"),
            ParentChildKind::Foster => Some("foster"),
            _ => None,
        };
        let mut placed = false;
        for family in &mut families {
            if family.spouses.contains(&parents[0]) {
                if !family.children.iter().any(|(id, _)| *id == children[0]) {
                    family.children.push((children[0].clone(), pedi));
                }
                placed = true;
            }
        }
        if !placed {
            families.push(Family {
                xref: format!("F{}", families.len() + 1),
                spouses: vec![parents[0].clone()],
                children: vec![(children[0].clone(), pedi)],
            });
        }
    }
    for relationship in &bundle.relationships {
        if matches!(
            relationship.kind,
            RelationshipKind::ParentChild { .. } | RelationshipKind::Spousal { .. }
        ) {
            continue;
        }
        warnings.push(format!(
            "relation {} ignorée : le format GEDCOM ne décrit pas « {} »",
            relationship.id,
            relationship.kind.code()
        ));
    }

    // ----- citations --------------------------------------------------------------
    let mut person_sources: BTreeMap<PersonId, Vec<String>> = BTreeMap::new();
    let mut event_sources: BTreeMap<EventId, Vec<String>> = BTreeMap::new();
    let mut relationship_sources: BTreeMap<RelationshipId, Vec<String>> = BTreeMap::new();
    for assertion in &bundle.assertions {
        let mut xrefs = Vec::new();
        for id in &assertion.source_ids {
            match source_xref.get(id) {
                Some(xref) => xrefs.push(xref.clone()),
                None => warnings.push(format!(
                    "assertion {} : la source citée {} n'est pas dans les données exportées",
                    assertion.id, id
                )),
            }
        }
        if xrefs.is_empty() {
            continue;
        }
        match &assertion.subject {
            genea_domain::SubjectRef::Person(id) => {
                person_sources.entry(id.clone()).or_default().extend(xrefs);
            }
            genea_domain::SubjectRef::Event(id) => {
                event_sources.entry(id.clone()).or_default().extend(xrefs);
            }
            genea_domain::SubjectRef::Relationship(id) => {
                relationship_sources
                    .entry(id.clone())
                    .or_default()
                    .extend(xrefs);
            }
            genea_domain::SubjectRef::Media(_) => warnings.push(format!(
                "assertion {} ignorée : les médias ne sont pas exportés en GEDCOM",
                assertion.id
            )),
        }
    }

    // ----- events grouping ---------------------------------------------------------
    // Events are written once per record they belong to: personal and generic
    // events under each subject's INDI, family events under the matching FAM.
    let mut person_events: BTreeMap<PersonId, Vec<&Event>> = BTreeMap::new();
    for event in &bundle.events {
        let kind = placement(&event.kind);
        let individual = matches!(kind, Placement::Individual(_) | Placement::Generic(_));
        if !individual {
            continue;
        }
        if matches!(kind, Placement::Generic(_)) {
            warnings.push(format!(
                "événement {} exporté comme EVEN générique avec TYPE",
                event.id
            ));
        }
        for participant in &event.participants {
            if matches!(participant.role, ParticipantRole::Subject) {
                person_events
                    .entry(participant.person_id.clone())
                    .or_default()
                    .push(event);
            }
        }
    }

    let mut written_events: BTreeSet<EventId> = BTreeSet::new();

    // ----- family indexes ---------------------------------------------------------------
    // Built once, so writing stays linear instead of scanning every family
    // for every person and every event for every family.
    let mut families_of_spouse: BTreeMap<PersonId, Vec<usize>> = BTreeMap::new();
    let mut families_of_child: BTreeMap<PersonId, Vec<usize>> = BTreeMap::new();
    for (index, family) in families.iter().enumerate() {
        for spouse in &family.spouses {
            families_of_spouse
                .entry(spouse.clone())
                .or_default()
                .push(index);
        }
        for (child, _) in &family.children {
            families_of_child
                .entry(child.clone())
                .or_default()
                .push(index);
        }
    }
    // The family formed by exactly these two spouses, if any.
    let couple_family = |first: &PersonId, second: &PersonId| -> Option<usize> {
        families_of_spouse
            .get(first)?
            .iter()
            .copied()
            .find(|&index| families[index].spouses.contains(second))
    };
    let mut family_events: BTreeMap<usize, Vec<(&'static str, &Event)>> = BTreeMap::new();
    for event in &bundle.events {
        let Placement::Family(tag) = placement(&event.kind) else {
            continue;
        };
        if let [first, second] = event.participants.as_slice()
            && let Some(index) = couple_family(&first.person_id, &second.person_id)
        {
            family_events.entry(index).or_default().push((tag, event));
        }
    }
    // A citation of a relationship is written on the family that actually
    // carries that relationship: the couple for a union, the family where the
    // parent is a spouse and the child a child for a filiation.
    let mut family_citations: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for relationship in &bundle.relationships {
        let Some(xrefs) = relationship_sources.get(&relationship.id) else {
            continue;
        };
        let with_role = |role: RelationshipRole| {
            relationship
                .participants
                .iter()
                .filter(move |participant| participant.role == role)
                .map(|participant| &participant.person_id)
        };
        let carrier = match &relationship.kind {
            RelationshipKind::Spousal { .. } => {
                let mut spouses = with_role(RelationshipRole::Spouse);
                match (spouses.next(), spouses.next()) {
                    (Some(first), Some(second)) => couple_family(first, second),
                    _ => None,
                }
            }
            RelationshipKind::ParentChild { .. } => {
                match (
                    with_role(RelationshipRole::Parent).next(),
                    with_role(RelationshipRole::Child).next(),
                ) {
                    (Some(parent), Some(child)) => families_of_spouse
                        .get(parent)
                        .into_iter()
                        .flatten()
                        .copied()
                        .find(|&index| {
                            families[index]
                                .children
                                .iter()
                                .any(|(candidate, _)| candidate == child)
                        }),
                    _ => None,
                }
            }
            _ => None,
        };
        match carrier {
            Some(index) => {
                let citations = family_citations.entry(index).or_default();
                for xref in xrefs {
                    if !citations.contains(xref) {
                        citations.push(xref.clone());
                    }
                }
            }
            None => warnings.push(format!(
                "citation(s) de la relation {} non exportée(s) : aucune famille GEDCOM ne porte cette relation",
                relationship.id
            )),
        }
    }

    // ----- HEAD ----------------------------------------------------------------------
    lines.push("0 HEAD".to_owned());
    lines.push("1 SOUR genea".to_owned());
    lines.push("2 NAME genea".to_owned());
    lines.push(format!("2 VERS {}", env!("CARGO_PKG_VERSION")));
    lines.push(format!(
        "1 DATE {}",
        bundle
            .generated_at
            .format("%d %b %Y")
            .to_string()
            .to_uppercase()
    ));
    lines.push("1 CHAR UTF-8".to_owned());
    lines.push("1 GEDC".to_owned());
    lines.push("2 VERS 5.5.1".to_owned());
    lines.push("2 FORM LINEAGE-LINKED".to_owned());

    // ----- INDI ------------------------------------------------------------------------
    let sex_by_person: BTreeMap<&PersonId, Option<&Sex>> = bundle
        .people
        .iter()
        .map(|p| (&p.id, p.sex.as_ref()))
        .collect();
    for person in &bundle.people {
        let Some(xref) = person_xref.get(&person.id) else {
            continue;
        };
        lines.push(format!("0 @{xref}@ INDI"));
        let mut names: Vec<&genea_domain::PersonName> =
            person.names.iter().filter(|n| n.is_primary).collect();
        names.extend(person.names.iter().filter(|n| !n.is_primary));
        for name in names {
            lines.push(format!("1 NAME {}", escape(&name.value)));
        }
        match sex_by_person.get(&person.id).copied().flatten() {
            Some(Sex::Other(_) | Sex::Intersex) => warnings.push(format!(
                "sexe non représentable en GEDCOM pour @{xref}@, SEX omis"
            )),
            Some(Sex::Male) => lines.push("1 SEX M".to_owned()),
            Some(Sex::Female) => lines.push("1 SEX F".to_owned()),
            None => {}
        }
        if let Some(notes) = &person.notes {
            write_note_lines(&mut lines, notes);
        }
        for xref in person_sources.get(&person.id).into_iter().flatten() {
            lines.push(format!("1 SOUR @{xref}@"));
        }
        for event in person_events.get(&person.id).into_iter().flatten() {
            let sources = event_sources.get(&event.id).cloned().unwrap_or_default();
            match placement(&event.kind) {
                Placement::Individual(tag) => {
                    write_event_lines(&mut lines, tag, event, &sources);
                    written_events.insert(event.id.clone());
                }
                Placement::Generic(label) => {
                    write_event_lines(&mut lines, "EVEN", event, &sources);
                    lines.push(format!("2 TYPE {}", escape(&label)));
                    written_events.insert(event.id.clone());
                }
                // Family events are written with their FAM record below.
                Placement::Family(_) => {}
            }
        }
        // A family may list the person as spouse, as child, or both; the
        // index keeps the families in their original order.
        let mut linked: BTreeSet<usize> = BTreeSet::new();
        linked.extend(families_of_spouse.get(&person.id).into_iter().flatten());
        linked.extend(families_of_child.get(&person.id).into_iter().flatten());
        for index in linked {
            let family = &families[index];
            if family.spouses.contains(&person.id) {
                lines.push(format!("1 FAMS @{}@", family.xref));
            }
            if family.children.iter().any(|(id, _)| id == &person.id) {
                lines.push(format!("1 FAMC @{}@", family.xref));
            }
        }
    }

    // ----- FAM ----------------------------------------------------------------------------
    for (index, family) in families.iter().enumerate() {
        lines.push(format!("0 @{}@ FAM", family.xref));
        for (position, spouse) in family.spouses.iter().enumerate() {
            let Some(xref) = person_xref.get(spouse) else {
                continue;
            };
            let tag = match sex_by_person.get(spouse).copied().flatten() {
                Some(Sex::Male) => "HUSB",
                Some(Sex::Female) => "WIFE",
                _ if position % 2 == 0 => "HUSB",
                _ => "WIFE",
            };
            lines.push(format!("1 {tag} @{xref}@"));
        }
        for (child, pedi) in &family.children {
            if let Some(xref) = person_xref.get(child) {
                lines.push(format!("1 CHIL @{xref}@"));
                if let Some(pedi) = pedi {
                    lines.push(format!("2 PEDI {pedi}"));
                }
            }
        }
        for (tag, event) in family_events.get(&index).into_iter().flatten() {
            let sources = event_sources.get(&event.id).cloned().unwrap_or_default();
            write_event_lines(&mut lines, tag, event, &sources);
            written_events.insert(event.id.clone());
        }
        for xref in family_citations.get(&index).into_iter().flatten() {
            lines.push(format!("1 SOUR @{xref}@"));
        }
    }

    // ----- SOUR -----------------------------------------------------------------------------
    for source in &bundle.sources {
        let Some(xref) = source_xref.get(&source.id) else {
            continue;
        };
        lines.push(format!("0 @{xref}@ SOUR"));
        lines.push(format!("1 TITL {}", escape(&source.title)));
        if let Some(repository) = &source.repository {
            lines.push(format!("1 REPO {}", escape(repository)));
        }
        if let Some(description) = &source.description {
            write_note_lines(&mut lines, description);
        }
    }

    lines.push("0 TRLR".to_owned());

    // ----- losses -----------------------------------------------------------------
    for event in &bundle.events {
        if !written_events.contains(&event.id) {
            warnings.push(format!(
                "événement {} ({}) non exporté : aucun individu sujet ni couple GEDCOM ne peut le porter",
                event.id,
                event.kind.code()
            ));
        }
    }
    if !bundle.media.is_empty() {
        warnings.push(format!(
            "{} média(s) non exporté(s) : GEDCOM ne transporte pas les fichiers joints",
            bundle.media.len()
        ));
    }

    GedcomExport {
        text: lines.join("\n"),
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use genea_domain::{
        Assertion, CalendarDate, EventParticipant, Person, PersonName, Place, Relationship,
        RelationshipParticipant, SiblingKind, Source, SourceKind, SpousalKind,
    };

    fn now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap()
    }

    fn bundle(
        people: Vec<Person>,
        events: Vec<Event>,
        relationships: Vec<Relationship>,
        sources: Vec<Source>,
        assertions: Vec<Assertion>,
    ) -> ExportBundle {
        ExportBundle {
            format: "genea-json",
            format_version: 1,
            schema_version: 1,
            generated_at: now(),
            people,
            events,
            relationships,
            sources,
            assertions,
            media: Vec::new(),
        }
    }

    #[test]
    fn formats_dates_in_the_gedcom_subset() {
        let exact = GenealogicalDate {
            from: CalendarDate::new(1900, Some(1), Some(12)).expect("calendar date"),
            to: None,
            qualifier: DateQualifier::Exact,
            original: None,
        };
        assert_eq!(format_gedcom_date(&exact), "12 JAN 1900");
        let about = GenealogicalDate {
            qualifier: DateQualifier::About,
            ..exact
        };
        assert_eq!(format_gedcom_date(&about), "ABT 12 JAN 1900");
        let with_original = GenealogicalDate {
            original: Some("vers 1900".to_owned()),
            ..about.clone()
        };
        // "vers 1900" is not in the GEDCOM subset: the structured form wins.
        assert_eq!(format_gedcom_date(&with_original), "ABT 12 JAN 1900");
        let parseable = GenealogicalDate {
            original: Some("12 JAN 1900".to_owned()),
            ..about
        };
        assert_eq!(format_gedcom_date(&parseable), "12 JAN 1900");
    }

    #[test]
    fn exports_people_families_and_sources() {
        let john = Person::new(
            PersonId::from_trusted("p1"),
            vec![PersonName::simple("Jean Dupont").expect("name")],
            Some(Sex::Male),
            None,
            now(),
        )
        .expect("person");
        let jane = Person::new(
            PersonId::from_trusted("p2"),
            vec![PersonName::simple("Jeanne Martin").expect("name")],
            Some(Sex::Female),
            Some("Une note\nsur deux lignes".to_owned()),
            now(),
        )
        .expect("person");
        let child = Person::new(
            PersonId::from_trusted("p3"),
            vec![PersonName::simple("Paul Dupont").expect("name")],
            None,
            None,
            now(),
        )
        .expect("person");

        let birth = Event::new(
            EventId::from_trusted("e1"),
            EventKind::Birth,
            Some(GenealogicalDate {
                from: CalendarDate::new(1900, Some(1), Some(12)).expect("date"),
                to: None,
                qualifier: DateQualifier::Exact,
                original: None,
            }),
            Some(Place::new("Lyon, France").expect("place")),
            vec![EventParticipant::new(
                PersonId::from_trusted("p1"),
                ParticipantRole::Subject,
            )],
            None,
            now(),
        )
        .expect("event");

        let marriage = Event::new(
            EventId::from_trusted("e2"),
            EventKind::Marriage,
            Some(GenealogicalDate {
                from: CalendarDate::new(1925, None, None).expect("date"),
                to: None,
                qualifier: DateQualifier::Exact,
                original: None,
            }),
            Some(Place::new("Paris").expect("place")),
            vec![
                EventParticipant::new(PersonId::from_trusted("p1"), ParticipantRole::Spouse),
                EventParticipant::new(PersonId::from_trusted("p2"), ParticipantRole::Spouse),
            ],
            None,
            now(),
        )
        .expect("event");

        let spousal = Relationship::new(
            RelationshipId::from_trusted("r1"),
            RelationshipKind::Spousal {
                kind: SpousalKind::Marriage,
            },
            vec![
                RelationshipParticipant::new(
                    PersonId::from_trusted("p1"),
                    RelationshipRole::Spouse,
                ),
                RelationshipParticipant::new(
                    PersonId::from_trusted("p2"),
                    RelationshipRole::Spouse,
                ),
            ],
            None,
            None,
            None,
            now(),
        )
        .expect("spousal");
        let filiation = Relationship::new(
            RelationshipId::from_trusted("r2"),
            RelationshipKind::ParentChild {
                kind: ParentChildKind::Biological,
            },
            vec![
                RelationshipParticipant::new(
                    PersonId::from_trusted("p1"),
                    RelationshipRole::Parent,
                ),
                RelationshipParticipant::new(PersonId::from_trusted("p3"), RelationshipRole::Child),
            ],
            None,
            None,
            None,
            now(),
        )
        .expect("filiation");

        let source = {
            let mut source = Source::new(
                genea_domain::SourceId::from_trusted("s1"),
                SourceKind::Other("gedcom".to_owned()),
                "Registre de Lyon".to_owned(),
                now(),
            )
            .expect("source");
            source.repository = Some("Archives municipales".to_owned());
            source
        };

        let data = bundle(
            vec![john, jane, child],
            vec![birth, marriage],
            vec![spousal, filiation],
            vec![source],
            Vec::new(),
        );
        let exported = export(&data);
        assert!(exported.warnings.is_empty(), "{:?}", exported.warnings);
        let text = exported.text;
        assert!(text.contains("0 @I1@ INDI"));
        assert!(text.contains("1 NAME Jean Dupont"));
        assert!(text.contains("1 SEX M"));
        assert!(text.contains("1 BIRT"));
        assert!(text.contains("2 DATE 12 JAN 1900"));
        assert!(text.contains("2 PLAC Lyon, France"));
        assert!(text.contains("2 CONT sur deux lignes"));
        assert!(text.contains("0 @F1@ FAM"));
        assert!(text.contains("1 HUSB @I1@"));
        assert!(text.contains("1 WIFE @I2@"));
        assert!(text.contains("1 CHIL @I3@"));
        assert!(text.contains("1 MARR"));
        assert!(text.contains("2 DATE 1925"));
        assert!(text.contains("0 @S1@ SOUR"));
        assert!(text.contains("1 TITL Registre de Lyon"));
        assert!(text.ends_with("0 TRLR"));
    }

    #[test]
    fn round_trips_through_the_importer() {
        // Build the same dataset as above through the parser instead, by
        // exporting first and re-importing the result.
        let john = Person::new(
            PersonId::from_trusted("p1"),
            vec![PersonName::simple("Jean Dupont").expect("name")],
            Some(Sex::Male),
            None,
            now(),
        )
        .expect("person");
        let spousal = Relationship::new(
            RelationshipId::from_trusted("r1"),
            RelationshipKind::Spousal {
                kind: SpousalKind::Marriage,
            },
            vec![
                RelationshipParticipant::new(
                    PersonId::from_trusted("p1"),
                    RelationshipRole::Spouse,
                ),
                RelationshipParticipant::new(
                    PersonId::from_trusted("p2"),
                    RelationshipRole::Spouse,
                ),
            ],
            None,
            None,
            None,
            now(),
        )
        .expect("relationship");
        let birth = Event::new(
            EventId::from_trusted("e1"),
            EventKind::Birth,
            Some(GenealogicalDate {
                from: CalendarDate::new(1900, Some(1), Some(12)).expect("date"),
                to: None,
                qualifier: DateQualifier::Exact,
                original: None,
            }),
            Some(Place::new("Lyon").expect("place")),
            vec![EventParticipant::new(
                PersonId::from_trusted("p1"),
                ParticipantRole::Subject,
            )],
            None,
            now(),
        )
        .expect("event");
        let jane = Person::new(
            PersonId::from_trusted("p2"),
            vec![PersonName::simple("Jeanne Martin").expect("name")],
            Some(Sex::Female),
            None,
            now(),
        )
        .expect("person");

        let data = bundle(
            vec![john, jane],
            vec![birth],
            vec![spousal],
            Vec::new(),
            Vec::new(),
        );
        let exported = export(&data);
        let parsed =
            crate::parse_gedcom(&exported.text, now(), "roundtrip.ged").expect("round-trip parse");
        assert_eq!(parsed.people.len(), 2);
        assert_eq!(parsed.events.len(), 1);
        assert_eq!(parsed.relationships.len(), 1);
        assert_eq!(parsed.stats.warnings, 0, "{:?}", parsed.warnings);
        let person = parsed
            .people
            .iter()
            .find(|p| p.display_name() == "Jean Dupont")
            .expect("john");
        assert_eq!(person.sex, Some(Sex::Male));
        assert_eq!(person.id.as_str(), "gedcom-I1");
        let event = &parsed.events[0];
        assert_eq!(event.kind, EventKind::Birth);
        assert_eq!(event.date.as_ref().expect("date").from.year, 1900);
        assert_eq!(event.place.as_ref().expect("place").name, "Lyon");
    }

    #[test]
    fn reuses_imported_xrefs_and_warns_on_unsupported_data() {
        let mut person = Person::new(
            PersonId::from_trusted("p-gedcom-I7"),
            vec![PersonName::simple("Ancien Import").expect("name")],
            Some(Sex::Intersex),
            None,
            now(),
        )
        .expect("person");
        person
            .metadata
            .insert("gedcom.xref".to_owned(), "@I7@".to_owned());
        let sibling = Relationship::new(
            RelationshipId::from_trusted("r1"),
            RelationshipKind::Sibling {
                kind: SiblingKind::Full,
            },
            vec![
                RelationshipParticipant::new(
                    PersonId::from_trusted("p1"),
                    RelationshipRole::Sibling,
                ),
                RelationshipParticipant::new(
                    PersonId::from_trusted("p2"),
                    RelationshipRole::Sibling,
                ),
            ],
            None,
            None,
            None,
            now(),
        )
        .expect("sibling relationship");
        let data = bundle(
            vec![person],
            Vec::new(),
            vec![sibling],
            Vec::new(),
            Vec::new(),
        );
        let exported = export(&data);
        assert!(exported.text.contains("0 @I7@ INDI"));
        assert!(
            exported
                .warnings
                .iter()
                .any(|w| w.contains("sexe non représentable"))
        );
        assert!(
            exported
                .warnings
                .iter()
                .any(|w| w.contains("ne décrit pas"))
        );
    }

    #[test]
    fn at_signs_and_multi_line_notes_survive_two_round_trips() {
        let notes = "voir @I1@ et a@b.fr\n\ntroisième ligne";
        let person = Person::new(
            PersonId::from_trusted("p1"),
            vec![PersonName::simple("Jean Dupont").expect("name")],
            None,
            Some(notes.to_owned()),
            now(),
        )
        .expect("person");
        let mut data = bundle(vec![person], Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for cycle in 0..2 {
            let exported = export(&data);
            let parsed =
                crate::parse_gedcom(&exported.text, now(), "roundtrip.ged").expect("parse");
            assert_eq!(parsed.people.len(), 1, "cycle {cycle}: {}", exported.text);
            assert_eq!(
                parsed.people[0].notes.as_deref(),
                Some(notes),
                "cycle {cycle}"
            );
            data = bundle(
                parsed.people,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            );
        }
    }

    #[test]
    fn a_line_break_in_a_single_line_value_cannot_forge_a_record() {
        assert_eq!(escape("Jean\n0 @I99@ INDI\r\0"), "Jean 0 @@I99@@ INDI  ");
        assert!(PersonName::simple("Jean\n0 @I99@ INDI").is_err());
    }

    #[test]
    fn family_xrefs_do_not_collide_with_imported_person_xrefs() {
        let mut first = Person::new(
            PersonId::from_trusted("p1"),
            vec![PersonName::simple("Un Conjoint").expect("name")],
            None,
            None,
            now(),
        )
        .expect("person");
        first
            .metadata
            .insert("gedcom.xref".to_owned(), "@F1@".to_owned());
        let second = Person::new(
            PersonId::from_trusted("p2"),
            vec![PersonName::simple("Autre Conjoint").expect("name")],
            None,
            None,
            now(),
        )
        .expect("person");
        let couple = Relationship::new(
            RelationshipId::from_trusted("r1"),
            RelationshipKind::Spousal {
                kind: genea_domain::SpousalKind::Marriage,
            },
            vec![
                genea_domain::RelationshipParticipant::new(
                    PersonId::from_trusted("p1"),
                    RelationshipRole::Spouse,
                ),
                genea_domain::RelationshipParticipant::new(
                    PersonId::from_trusted("p2"),
                    RelationshipRole::Spouse,
                ),
            ],
            None,
            None,
            None,
            now(),
        )
        .expect("relationship");
        let exported = export(&bundle(
            vec![first, second],
            Vec::new(),
            vec![couple],
            Vec::new(),
            Vec::new(),
        ));
        assert!(exported.text.contains("0 @F1@ INDI"), "{}", exported.text);
        assert!(!exported.text.contains("0 @F1@ FAM"), "{}", exported.text);
        assert_eq!(
            exported.text.matches(" FAM\n").count(),
            1,
            "{}",
            exported.text
        );
    }

    #[test]
    fn an_event_no_record_can_carry_is_reported() {
        let person = Person::new(
            PersonId::from_trusted("p1"),
            vec![PersonName::simple("Témoin Seul").expect("name")],
            None,
            None,
            now(),
        )
        .expect("person");
        let event = Event::new(
            EventId::from_trusted("e1"),
            EventKind::Birth,
            None,
            None,
            vec![genea_domain::EventParticipant::new(
                PersonId::from_trusted("p1"),
                ParticipantRole::Witness,
            )],
            None,
            now(),
        )
        .expect("event");
        let exported = export(&bundle(
            vec![person],
            vec![event],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ));
        assert!(
            exported
                .warnings
                .iter()
                .any(|warning| warning.contains("e1") && warning.contains("non exporté")),
            "{:?}",
            exported.warnings
        );
    }
}
