//! Minimal GEDCOM 5.x import.
//!
//! Scope: `INDI`, `FAM` and `SOUR` records; `NAME`/`SEX`; the events `BIRT`,
//! `DEAT`, `BAPM`, `CHR`, `BURI`, `OCCU`, `RESI`, `NATU`, `EMIG`, `IMMI`,
//! `MARR` and `DIV` with `DATE` and `PLAC`, plus typed `EVEN` events; `FAM`
//! `HUSB`/`WIFE`/`CHIL` links with the `PEDI` filiation qualifier; `SOUR`
//! citations turned into provenance assertions, with `REPO` pointers resolved
//! to repository names and `NOTE` pointers resolved to level-0 `NOTE`
//! records.
//!
//! Everything else is reported as a warning, never silently dropped. This is
//! deliberately not a complete GEDCOM implementation: `OBJE` media, `SUBM`,
//! embedded multimedia and most pedigree-conclusion qualifiers are ignored.
//!
//! Imported identifiers are deterministic so a reimport can be detected
//! instead of duplicated when `skip_existing` is used: `gedcom-<xref>` for
//! records, and for derived entities an identifier built from what they
//! describe rather than from a global extraction counter —
//! `gedcom-<xref>-<TAG>-<n>` for the n-th `TAG` event of a record,
//! `gedcom-r-<person>-<person>-<kind>` for a relationship and
//! `gedcom-a-<subject>-<source>` for a citation. Adding a record or an event
//! to the file therefore does not renumber the others.

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use genea_domain::{
    Assertion, AssertionId, AssertionStatus, CalendarDate, DateQualifier, Event, EventId,
    EventKind, EventParticipant, GenealogicalDate, NameKind, ParentChildKind, ParticipantRole,
    Person, PersonId, PersonName, Place, Relationship, RelationshipId, RelationshipKind,
    RelationshipParticipant, RelationshipRole, Sex, Source, SourceId, SourceKind, SpousalKind,
    SubjectRef,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum number of warnings retained. The total is still reported.
const MAX_WARNINGS: usize = 500;

/// Defensive parser limits. They are far above normal family files while
/// preventing a malformed or hostile import from consuming unbounded CPU/RAM.
pub const MAX_GEDCOM_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_GEDCOM_LINES: usize = 1_000_000;
pub const MAX_GEDCOM_NODES: usize = 500_000;

#[derive(Debug, Error)]
pub enum GedcomError {
    #[error("le fichier ne contient aucun enregistrement de niveau 0")]
    Empty,
    #[error(
        "fichier GEDCOM trop volumineux ou trop complexe : {what} vaut {count}, limite {limit}"
    )]
    TooLarge {
        what: &'static str,
        count: usize,
        limit: usize,
    },
    #[error("la ligne {line} est invalide : {text}")]
    MalformedLine { line: usize, text: String },
}

/// Outcome of [`crate::Application::import_gedcom`].
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ImportReport {
    pub imported: GedcomStats,
    pub skipped_existing: u64,
    pub warnings: usize,
}

/// Result of a GEDCOM parse: domain entities ready to be committed, plus
/// statistics and non-fatal warnings.
#[derive(Debug, Default)]
pub struct ParsedGedcom {
    pub people: Vec<Person>,
    pub events: Vec<Event>,
    pub relationships: Vec<Relationship>,
    pub sources: Vec<Source>,
    pub assertions: Vec<Assertion>,
    pub stats: GedcomStats,
    pub warnings: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub struct GedcomStats {
    pub people: usize,
    pub events: usize,
    pub relationships: usize,
    pub sources: usize,
    pub assertions: usize,
    pub warnings: usize,
}

// ------------------------------------------------------------------ line tree

#[derive(Debug)]
struct Node {
    level: u8,
    xref: Option<String>,
    tag: String,
    value: String,
    children: Vec<usize>,
}

impl Node {
    fn new(level: u8, xref: Option<String>, tag: String, value: String) -> Self {
        Self {
            level,
            xref,
            tag,
            value,
            children: Vec::new(),
        }
    }
}

enum RawLine {
    Record {
        level: u8,
        xref: Option<String>,
        tag: String,
        value: String,
    },
    /// A line starting with whitespace continues the previous value.
    Continuation(String),
}

fn parse_raw_lines(text: &str) -> (Vec<RawLine>, Warnings) {
    let mut lines = Vec::new();
    let mut warnings = Warnings::default();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            lines.push(RawLine::Continuation(line.trim().to_owned()));
            continue;
        }
        let digits: String = line.chars().take_while(char::is_ascii_digit).collect();
        let Ok(level) = digits.parse::<u8>() else {
            push_warning(
                &mut warnings,
                format!("ligne {} ignorée : niveau absent (« {} »)", index + 1, line),
            );
            continue;
        };
        let rest = line[digits.len()..].trim_start();
        if rest.is_empty() {
            push_warning(
                &mut warnings,
                format!("ligne {} ignorée : balise absente", index + 1),
            );
            continue;
        }
        let (xref, rest) = if let Some(after) = rest.strip_prefix('@') {
            if let Some(end) = after.find('@') {
                let xref = after[..end].to_owned();
                (Some(xref), after[end + 1..].trim_start())
            } else {
                push_warning(
                    &mut warnings,
                    format!("ligne {} : pointeur @ non fermé", index + 1),
                );
                (None, after)
            }
        } else {
            (None, rest)
        };
        let mut parts = rest.splitn(2, char::is_whitespace);
        let tag = parts.next().unwrap_or_default().to_uppercase();
        if tag.is_empty() {
            push_warning(
                &mut warnings,
                format!("ligne {} ignorée : balise absente", index + 1),
            );
            continue;
        }
        let raw_value = parts.next().unwrap_or_default();
        // `CONC` glues raw fragments together, so its spacing is significant.
        let raw_value = if tag == "CONC" || tag == "CONT" {
            raw_value
        } else {
            raw_value.trim()
        };
        // The exporter doubles a literal `@`; undo it so round-trips are stable.
        let value = raw_value.replace("@@", "@");
        lines.push(RawLine::Record {
            level,
            xref,
            tag,
            value,
        });
    }
    (lines, warnings)
}

/// Builds the record tree. Returns all nodes and the indices of level-0 roots.
fn build_tree(lines: &[RawLine]) -> (Vec<Node>, Vec<usize>) {
    let mut nodes: Vec<Node> = Vec::new();
    let mut roots = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for line in lines {
        match line {
            RawLine::Continuation(text) => {
                if let Some(&last) = stack.last() {
                    if !nodes[last].value.is_empty() {
                        nodes[last].value.push(' ');
                    }
                    nodes[last].value.push_str(text);
                }
            }
            RawLine::Record {
                level,
                xref,
                tag,
                value,
            } => {
                while stack
                    .last()
                    .is_some_and(|&index| nodes[index].level >= *level)
                {
                    stack.pop();
                }
                let index = nodes.len();
                nodes.push(Node::new(*level, xref.clone(), tag.clone(), value.clone()));
                if let Some(&parent) = stack.last() {
                    nodes[parent].children.push(index);
                } else {
                    roots.push(index);
                }
                stack.push(index);
            }
        }
    }
    for &root in &roots {
        merge_continuations(&mut nodes, root);
    }
    (nodes, roots)
}

/// Folds `CONT`/`CONC` child records into the parent value.
fn merge_continuations(nodes: &mut [Node], index: usize) {
    let children = std::mem::take(&mut nodes[index].children);
    let mut kept = Vec::with_capacity(children.len());
    for child in children {
        let tag = nodes[child].tag.as_str();
        if tag == "CONT" || tag == "CONC" {
            // `CONT` is a line break (empty lines included), `CONC` a plain
            // concatenation without separator.
            let piece = std::mem::take(&mut nodes[child].value);
            if tag == "CONT" {
                nodes[index].value.push('\n');
            }
            nodes[index].value.push_str(&piece);
        } else {
            kept.push(child);
        }
    }
    nodes[index].children = kept;
    let children = nodes[index].children.clone();
    for child in children {
        merge_continuations(nodes, child);
    }
}

// ------------------------------------------------------------------ helpers

fn children(nodes: &[Node], index: usize, tag: &str) -> Vec<usize> {
    nodes[index]
        .children
        .iter()
        .copied()
        .filter(|&child| nodes[child].tag == tag)
        .collect()
}

fn child_values(nodes: &[Node], index: usize, tag: &str) -> Vec<String> {
    children(nodes, index, tag)
        .into_iter()
        .map(|child| nodes[child].value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .collect()
}

fn first_child_value(nodes: &[Node], index: usize, tag: &str) -> Option<String> {
    child_values(nodes, index, tag).into_iter().next()
}

/// `@XREF@` → `XREF`.
fn pointer(value: &str) -> Option<String> {
    let value = value.trim();
    value
        .strip_prefix('@')
        .and_then(|rest| rest.strip_suffix('@'))
        .map(ToOwned::to_owned)
}

/// Warnings kept for display (bounded) plus the real number raised.
#[derive(Debug, Default)]
struct Warnings {
    kept: Vec<String>,
    total: usize,
}

impl Warnings {
    fn merge(&mut self, other: Self) {
        self.total += other.total;
        let room = MAX_WARNINGS.saturating_sub(self.kept.len());
        self.kept.extend(other.kept.into_iter().take(room));
    }
}

fn push_warning(warnings: &mut Warnings, warning: String) {
    warnings.total += 1;
    if warnings.kept.len() < MAX_WARNINGS {
        warnings.kept.push(warning);
    }
}

// -------------------------------------------------------------------- dates

fn month_from_token(token: &str) -> Option<u8> {
    Some(match token {
        "JAN" | "JANUARY" | "JANVIER" | "JANV" => 1,
        "FEB" | "FEBRUARY" | "FEVRIER" | "FÉVRIER" | "FEV" | "FÉV" => 2,
        "MAR" | "MARCH" | "MARS" => 3,
        "APR" | "APRIL" | "AVRIL" | "AVR" => 4,
        "MAY" | "MAI" => 5,
        "JUN" | "JUNE" | "JUIN" => 6,
        "JUL" | "JULY" | "JUILLET" | "JUIL" => 7,
        "AUG" | "AUGUST" | "AOUT" | "AOÛT" => 8,
        "SEP" | "SEPT" | "SEPTEMBER" | "SEPTEMBRE" => 9,
        "OCT" | "OCTOBER" | "OCTOBRE" => 10,
        "NOV" | "NOVEMBER" | "NOVEMBRE" => 11,
        "DEC" | "DECEMBER" | "DECEMBRE" | "DÉCEMBRE" => 12,
        _ => return None,
    })
}

/// Parses the GEDCOM date subset: `YYYY`, `DD MON YYYY`, `MON YYYY`,
/// `ABT/ABOUT/CIRCA`, `BEF/BEFORE`, `AFT/AFTER`, `BET d1 AND d2`,
/// `FROM d1 TO d2`, with English and French month names.
///
/// `pub(crate)`: the exporter reuses it to decide whether an original date
/// wording is safe to re-emit verbatim.
pub(crate) fn parse_gedcom_date(text: &str) -> Option<GenealogicalDate> {
    let cleaned: Vec<String> = text
        .split_whitespace()
        .map(|token| {
            token
                .trim_matches(|c: char| c == ',' || c == '.' || c == '(' || c == ')')
                .to_uppercase()
        })
        .filter(|token| !token.is_empty())
        .collect();
    if cleaned.is_empty() {
        return None;
    }

    let mut index = 0;
    let mut qualifier = DateQualifier::Exact;
    let mut range: Option<(Vec<String>, Vec<String>)> = None;
    match cleaned.first().map(String::as_str) {
        Some("ABT" | "ABOUT" | "CIRCA" | "EST" | "ESTIMATED") => {
            qualifier = DateQualifier::About;
            index = 1;
        }
        Some("BEF" | "BEFORE") => {
            qualifier = DateQualifier::Before;
            index = 1;
        }
        Some("AFT" | "AFTER") => {
            qualifier = DateQualifier::After;
            index = 1;
        }
        Some("BET") => {
            if let Some(and) = cleaned.iter().position(|token| token == "AND")
                && and > 1
                && and + 1 < cleaned.len()
            {
                range = Some((cleaned[1..and].to_vec(), cleaned[and + 1..].to_vec()));
            }
        }
        Some("FROM") => {
            if let Some(to) = cleaned.iter().position(|token| token == "TO")
                && to > 1
                && to + 1 < cleaned.len()
            {
                range = Some((cleaned[1..to].to_vec(), cleaned[to + 1..].to_vec()));
            }
        }
        _ => {}
    }

    if let Some((start, end)) = range {
        let from = parse_calendar(&start)?;
        let to = parse_calendar(&end)?;
        return GenealogicalDate::between(from, to)
            .ok()
            .map(|date| date.with_original(text.trim()));
    }

    let from = parse_calendar(&cleaned[index..])?;
    Some(GenealogicalDate {
        from,
        to: None,
        qualifier,
        original: Some(text.trim().to_owned()),
    })
}

fn parse_calendar(tokens: &[String]) -> Option<CalendarDate> {
    let mut year = None;
    let mut month = None;
    let mut day = None;
    for token in tokens {
        if let Some(value) = month_from_token(token) {
            if month.replace(value).is_some() {
                return None;
            }
            continue;
        }
        if token.is_empty() || !token.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let Ok(number) = token.parse::<i32>() else {
            return None;
        };
        if number >= 1000 {
            if year.replace(number).is_some() {
                return None;
            }
        } else if (1..=31).contains(&number) && day.is_none() {
            day = Some(number as u8);
        } else if year.is_none() && number >= 100 {
            year = Some(number);
        } else {
            // Includes two-digit years (`12 JAN 99`): ambiguous, so the date
            // is reported as unrecognised instead of becoming the year 99.
            return None;
        }
    }
    CalendarDate::new(year?, month, day).ok()
}

// ---------------------------------------------------------------- extraction

struct Context<'a> {
    nodes: &'a [Node],
    by_xref: &'a HashMap<String, usize>,
    now: DateTime<Utc>,
    import_name: &'a str,
    people: Vec<Person>,
    events: Vec<Event>,
    relationships: Vec<Relationship>,
    sources: Vec<Source>,
    assertions: Vec<Assertion>,
    warnings: Warnings,
    /// Person identifiers already extracted, for O(1) pointer resolution.
    person_ids: HashSet<PersonId>,
    /// (parent, child, kind code) already emitted, to avoid duplicates when
    /// several `FAM` records describe the same links.
    seen_relationships: HashSet<(String, String, String)>,
    /// (subject code, source xref) already turned into an assertion.
    seen_citations: BTreeSet<(String, String)>,
    /// Events already emitted per `<record xref>-<TAG>`.
    event_counts: HashMap<String, usize>,
}

/// Strips the import prefix so derived identifiers stay short and readable.
fn bare(id: &str) -> &str {
    id.strip_prefix("gedcom-").unwrap_or(id)
}

fn relationship_id(first: &PersonId, second: &PersonId, kind: &str) -> RelationshipId {
    RelationshipId::from_trusted(format!(
        "gedcom-r-{}-{}-{kind}",
        bare(first.as_str()),
        bare(second.as_str())
    ))
}

impl Context<'_> {
    fn warn(&mut self, warning: String) {
        push_warning(&mut self.warnings, warning);
    }

    fn person_id(xref: &str) -> PersonId {
        PersonId::from_trusted(format!("gedcom-{xref}"))
    }

    /// Raw `DATE` child value, following `@XREF@` pointers when possible.
    fn date_text_of(&self, node: usize) -> Option<String> {
        let raw = first_child_value(self.nodes, node, "DATE")?;
        if let Some(xref) = pointer(&raw)
            && let Some(&target) = self.by_xref.get(&xref)
            && let Some(resolved) = first_child_value(self.nodes, target, "DATE")
        {
            return Some(resolved);
        }
        Some(raw)
    }

    fn place_of(&mut self, node: usize) -> Option<Place> {
        let value = first_child_value(self.nodes, node, "PLAC")?;
        match Place::new(value) {
            Ok(place) => Some(place),
            Err(error) => {
                let tag = self.nodes[node].tag.clone();
                self.warn(format!("lieu ignoré ({tag}) : {error}"));
                None
            }
        }
    }

    fn description_of(&self, node: usize) -> Option<String> {
        let notes = self.note_values_of(node);
        if notes.is_empty() {
            None
        } else {
            Some(notes.join("\n"))
        }
    }

    /// `NOTE` values of a node, resolving `@N@` pointers to level-0 `NOTE`
    /// records instead of importing the pointer text verbatim.
    fn note_values_of(&self, node: usize) -> Vec<String> {
        children(self.nodes, node, "NOTE")
            .into_iter()
            .map(|note_node| {
                let raw = self.nodes[note_node].value.trim().to_owned();
                if let Some(note_xref) = pointer(&raw)
                    && let Some(&target) = self.by_xref.get(&note_xref)
                {
                    return self.nodes[target].value.trim().to_owned();
                }
                raw
            })
            .filter(|value| !value.is_empty())
            .collect()
    }

    /// `SOUR` pointers directly under `node`.
    fn source_xrefs_of(&self, node: usize) -> Vec<String> {
        child_values(self.nodes, node, "SOUR")
            .into_iter()
            .filter_map(|value| pointer(&value))
            .collect()
    }

    fn add_metadata(metadata: &mut genea_domain::Metadata, ctx: &Context<'_>, xref: &str) {
        metadata.insert("gedcom.xref".to_owned(), format!("@{xref}@"));
        metadata.insert("import.source".to_owned(), ctx.import_name.to_owned());
    }

    fn citation(&mut self, subject: SubjectRef, source_xref: &str) {
        let key = (subject.code(), source_xref.to_owned());
        if !self.seen_citations.insert(key) {
            return;
        }
        let source_id = SourceId::from_trusted(format!("gedcom-{source_xref}"));
        let documented = self.by_xref.contains_key(source_xref);
        let proposition = format!("Import GEDCOM : donnée associée à la source « {source_xref} »");
        let assertion = match Assertion::new(
            AssertionId::from_trusted(format!("gedcom-a-{}-{source_xref}", bare(subject.id()))),
            subject,
            proposition,
            if documented {
                AssertionStatus::Documented
            } else {
                AssertionStatus::Uncertain
            },
            if documented {
                vec![source_id]
            } else {
                Vec::new()
            },
            Some("import:gedcom".to_owned()),
            None,
            self.now,
        ) {
            Ok(assertion) => assertion,
            Err(error) => {
                self.warn(format!("assertion de provenance ignorée : {error}"));
                return;
            }
        };
        self.assertions.push(assertion);
    }

    fn event_from_node(
        &mut self,
        owner_xref: &str,
        node: usize,
        kind: EventKind,
        participants: Vec<EventParticipant>,
        description_override: Option<String>,
    ) {
        let tag = self.nodes[node].tag.clone();
        let date = if let Some(text) = self.date_text_of(node) {
            if let Some(date) = parse_gedcom_date(&text) {
                Some(date)
            } else {
                self.warn(format!("date GEDCOM non reconnue « {text} » ({tag})"));
                None
            }
        } else {
            None
        };
        let place = self.place_of(node);
        let description = match (description_override, self.description_of(node)) {
            (Some(extra), Some(notes)) => Some(format!("{extra}\n{notes}")),
            (Some(extra), None) => Some(extra),
            (None, notes) => notes,
        };
        let count = self
            .event_counts
            .entry(format!("{owner_xref}-{tag}"))
            .or_insert(0);
        *count += 1;
        let id = EventId::from_trusted(format!("gedcom-{owner_xref}-{tag}-{count}"));
        let mut event = match Event::new(id, kind, date, place, participants, description, self.now)
        {
            Ok(event) => event,
            Err(error) => {
                self.warn(format!("événement {tag} ignoré : {error}"));
                return;
            }
        };
        event
            .metadata
            .insert("import.source".to_owned(), self.import_name.to_owned());
        let event_id = event.id.clone();
        for xref in self.source_xrefs_of(node) {
            self.citation(SubjectRef::Event(event_id.clone()), &xref);
        }
        self.events.push(event);
    }
}

/// Maps a `PEDI` qualifier to the filiation nature, defaulting to unknown.
fn parent_child_kind(pedi: &str) -> ParentChildKind {
    match pedi.trim().to_ascii_uppercase().as_str() {
        "BIRTH" | "BIOLOGICAL" => ParentChildKind::Biological,
        "ADOPTED" => ParentChildKind::Adoptive,
        "FOSTER" => ParentChildKind::Foster,
        "STEP" => ParentChildKind::Step,
        "GUARDIAN" => ParentChildKind::Guardian,
        "" | "UNKNOWN" => ParentChildKind::Unknown,
        other => ParentChildKind::Other(other.to_ascii_lowercase()),
    }
}

/// Maps an `INDI` subordinate tag to an event kind, when supported.
fn indi_event_kind(tag: &str) -> Option<EventKind> {
    Some(match tag {
        "BIRT" => EventKind::Birth,
        "DEAT" => EventKind::Death,
        "BAPM" | "CHR" => EventKind::Baptism,
        "BURI" => EventKind::Burial,
        "OCCU" => EventKind::Occupation,
        "RESI" => EventKind::Residence,
        "NATU" => EventKind::Custom("naturalisation".to_owned()),
        "EMIG" | "IMMI" => EventKind::Migration,
        _ => return None,
    })
}

/// Maps a `FAM` subordinate tag to an event kind.
fn fam_event_kind(tag: &str) -> Option<EventKind> {
    Some(match tag {
        "MARR" => EventKind::Marriage,
        "DIV" => EventKind::Divorce,
        _ => return None,
    })
}

/// GEDCOM `NAME` value → display name. `/Surname/` markers are removed and
/// whitespace collapsed; the result stays faithful to the source wording.
fn display_name(raw: &str) -> String {
    raw.replace('/', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_person(ctx: &mut Context<'_>, node: usize) {
    let xref = ctx.nodes[node]
        .xref
        .clone()
        .unwrap_or_else(|| format!("i{node}"));
    let raw_names = child_values(ctx.nodes, node, "NAME");
    let mut names = Vec::new();
    for (position, raw) in raw_names.iter().enumerate() {
        let value = display_name(raw);
        if value.is_empty() {
            continue;
        }
        let kind = if position == 0 {
            NameKind::Birth
        } else {
            NameKind::Other("gedcom".to_owned())
        };
        match PersonName::new(value, kind, position == 0) {
            Ok(name) => names.push(name),
            Err(error) => ctx.warn(format!("nom ignoré pour @{xref}@ : {error}")),
        }
    }
    if names.is_empty() {
        // Fall back to GIVN + SURN when no usable NAME record exists.
        let given = first_child_value(ctx.nodes, node, "GIVN");
        let surname = first_child_value(ctx.nodes, node, "SURN");
        let composed = [given, surname]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        if !composed.trim().is_empty()
            && let Ok(name) = PersonName::simple(composed)
        {
            names.push(name);
        }
    }
    if names.is_empty() {
        ctx.warn(format!("@{xref}@ ignoré : aucun nom exploitable"));
        return;
    }

    let sex = first_child_value(ctx.nodes, node, "SEX").and_then(|value| {
        match value.trim().chars().next().map(|c| c.to_ascii_uppercase()) {
            Some('M') => Some(Sex::Male),
            Some('F') => Some(Sex::Female),
            _ => None,
        }
    });
    let notes = {
        let notes = ctx.note_values_of(node);
        if notes.is_empty() {
            None
        } else {
            Some(notes.join("\n"))
        }
    };

    let id = Context::person_id(&xref);
    let mut person = match Person::new(id, names, sex, notes, ctx.now) {
        Ok(person) => person,
        Err(error) => {
            ctx.warn(format!("@{xref}@ ignoré : {error}"));
            return;
        }
    };
    Context::add_metadata(&mut person.metadata, ctx, &xref);
    let subject = SubjectRef::Person(person.id.clone());
    for source_xref in ctx.source_xrefs_of(node) {
        ctx.citation(subject.clone(), &source_xref);
    }
    // The links themselves come from the FAM records; a pointer to a family
    // that does not exist would otherwise vanish without a trace.
    for tag in ["FAMC", "FAMS"] {
        for value in child_values(ctx.nodes, node, tag) {
            if let Some(family) = pointer(&value)
                && !ctx.by_xref.contains_key(&family)
            {
                ctx.warn(format!(
                    "{tag} @{family}@ introuvable (individu @{xref}@) : lien familial ignoré"
                ));
            }
        }
    }
    ctx.person_ids.insert(person.id.clone());
    ctx.people.push(person);

    // Subordinate events.
    let event_nodes: Vec<usize> = ctx.nodes[node]
        .children
        .iter()
        .copied()
        .filter(|&child| {
            indi_event_kind(&ctx.nodes[child].tag).is_some() || ctx.nodes[child].tag == "EVEN"
        })
        .collect();
    for event_node in event_nodes {
        let tag = ctx.nodes[event_node].tag.clone();
        let (kind, description_override) = if tag == "EVEN" {
            // Typed generic events: the EVEN value describes the event and
            // the TYPE qualifier names its kind, mirroring the exporter.
            let label = first_child_value(ctx.nodes, event_node, "TYPE")
                .unwrap_or_else(|| "even".to_owned());
            let description = ctx.nodes[event_node].value.trim().to_owned();
            (
                EventKind::Custom(label),
                (!description.is_empty()).then_some(description),
            )
        } else {
            (indi_event_kind(&tag).unwrap_or(EventKind::Birth), None)
        };
        let participant =
            EventParticipant::new(Context::person_id(&xref), ParticipantRole::Subject);
        ctx.event_from_node(
            &xref,
            event_node,
            kind,
            vec![participant],
            description_override,
        );
    }
}

fn extract_source(ctx: &mut Context<'_>, node: usize) {
    let xref = ctx.nodes[node]
        .xref
        .clone()
        .unwrap_or_else(|| format!("s{node}"));
    let title = first_child_value(ctx.nodes, node, "TITL")
        .unwrap_or_else(|| format!("Source GEDCOM @{xref}@"));
    let id = SourceId::from_trusted(format!("gedcom-{xref}"));
    let mut source = match Source::new(id, SourceKind::Other("gedcom".to_owned()), title, ctx.now) {
        Ok(source) => source,
        Err(error) => {
            ctx.warn(format!("source @{xref}@ ignorée : {error}"));
            return;
        }
    };
    source.repository = first_child_value(ctx.nodes, node, "REPO").map(|repository| {
        // A `REPO` value may point to a level-0 repository record; resolve
        // its NAME instead of importing the pointer text.
        match pointer(&repository).and_then(|xref| ctx.by_xref.get(&xref).copied()) {
            Some(target) => {
                let name = first_child_value(ctx.nodes, target, "NAME").unwrap_or_default();
                if name.trim().is_empty() {
                    ctx.nodes[target].value.trim().to_owned()
                } else {
                    name
                }
            }
            None => repository,
        }
    });
    let notes = ctx.note_values_of(node);
    source.description = if notes.is_empty() {
        None
    } else {
        Some(notes.join("\n"))
    };
    source
        .metadata
        .insert("gedcom.xref".to_owned(), format!("@{xref}@"));
    source
        .metadata
        .insert("import.source".to_owned(), ctx.import_name.to_owned());
    ctx.sources.push(source);
}

fn resolve_person(ctx: &Context<'_>, xref: &str) -> Option<PersonId> {
    let id = Context::person_id(xref);
    ctx.person_ids.contains(&id).then_some(id)
}

fn extract_family(ctx: &mut Context<'_>, node: usize) {
    let xref = ctx.nodes[node]
        .xref
        .clone()
        .unwrap_or_else(|| format!("f{node}"));
    let mut spouse_xrefs: Vec<String> = Vec::new();
    let mut child_xrefs: Vec<(String, ParentChildKind)> = Vec::new();
    let mut event_nodes: Vec<usize> = Vec::new();
    let mut fam_source_xrefs: Vec<String> = Vec::new();

    for &child in &ctx.nodes[node].children {
        let tag = ctx.nodes[child].tag.as_str();
        match tag {
            "HUSB" | "WIFE" => {
                if let Some(pointer_xref) = pointer(&ctx.nodes[child].value) {
                    spouse_xrefs.push(pointer_xref);
                }
            }
            "CHIL" => {
                if let Some(pointer_xref) = pointer(&ctx.nodes[child].value) {
                    let pedi = first_child_value(ctx.nodes, child, "PEDI")
                        .map_or(ParentChildKind::Unknown, |value| parent_child_kind(&value));
                    child_xrefs.push((pointer_xref, pedi));
                }
            }
            "MARR" | "DIV" => event_nodes.push(child),
            "SOUR" => {
                if let Some(pointer_xref) = pointer(&ctx.nodes[child].value) {
                    fam_source_xrefs.push(pointer_xref);
                }
            }
            _ => {}
        }
    }

    // Resolve pointers; dangling references become warnings.
    let mut spouse_ids: Vec<PersonId> = Vec::new();
    for member_xref in &spouse_xrefs {
        match resolve_person(ctx, member_xref) {
            Some(id) if !spouse_ids.contains(&id) => spouse_ids.push(id),
            Some(_) => {}
            None => ctx.warn(format!("@{member_xref}@ introuvable (famille @{xref}@)")),
        }
    }
    let mut child_ids: Vec<(PersonId, ParentChildKind)> = Vec::new();
    for member_xref in &child_xrefs {
        match resolve_person(ctx, &member_xref.0) {
            Some(id) if !child_ids.iter().any(|(known, _)| *known == id) => {
                child_ids.push((id, member_xref.1.clone()));
            }
            Some(_) => {}
            None => ctx.warn(format!(
                "@{}@ introuvable (famille @{xref}@)",
                member_xref.0
            )),
        }
    }

    let mut relationship_ids: Vec<RelationshipId> = Vec::new();

    // Spousal relationships: each unique pair of recorded spouses.
    let has_marriage_event = event_nodes
        .iter()
        .any(|&event| ctx.nodes[event].tag == "MARR");
    for (position, left) in spouse_ids.iter().enumerate() {
        for right in spouse_ids.iter().skip(position + 1) {
            // A couple is the same whichever spouse is listed first.
            let (left, right) = if left <= right {
                (left, right)
            } else {
                (right, left)
            };
            let key = (
                left.as_str().to_owned(),
                right.as_str().to_owned(),
                "spousal".to_owned(),
            );
            if !ctx.seen_relationships.insert(key) {
                continue;
            }
            let kind = if has_marriage_event {
                RelationshipKind::Spousal {
                    kind: SpousalKind::Marriage,
                }
            } else {
                RelationshipKind::Spousal {
                    kind: SpousalKind::Unknown,
                }
            };
            let id = relationship_id(left, right, "spousal");
            let participants = vec![
                RelationshipParticipant::new(left.clone(), RelationshipRole::Spouse),
                RelationshipParticipant::new(right.clone(), RelationshipRole::Spouse),
            ];
            match Relationship::new(id, kind, participants, None, None, None, ctx.now) {
                Ok(mut relationship) => {
                    relationship
                        .metadata
                        .insert("gedcom.xref".to_owned(), format!("@{xref}@"));
                    relationship
                        .metadata
                        .insert("import.source".to_owned(), ctx.import_name.to_owned());
                    relationship_ids.push(relationship.id.clone());
                    ctx.relationships.push(relationship);
                }
                Err(error) => ctx.warn(format!("relation conjugale @{xref}@ ignorée : {error}")),
            }
        }
    }

    // Parent/child relationships: every recorded spouse is a parent of every
    // recorded child, with the nature given by the child's `PEDI` qualifier
    // when present (biological, adoptive, foster, step, guardian).
    for parent in &spouse_ids {
        for (child, child_kind) in &child_ids {
            let key = (
                parent.as_str().to_owned(),
                child.as_str().to_owned(),
                "parent_child".to_owned(),
            );
            if !ctx.seen_relationships.insert(key) {
                continue;
            }
            let kind = RelationshipKind::ParentChild {
                kind: child_kind.clone(),
            };
            let id = relationship_id(parent, child, "parent");
            let participants = vec![
                RelationshipParticipant::new(parent.clone(), RelationshipRole::Parent),
                RelationshipParticipant::new(child.clone(), RelationshipRole::Child),
            ];
            match Relationship::new(id, kind, participants, None, None, None, ctx.now) {
                Ok(mut relationship) => {
                    relationship
                        .metadata
                        .insert("gedcom.xref".to_owned(), format!("@{xref}@"));
                    relationship
                        .metadata
                        .insert("import.source".to_owned(), ctx.import_name.to_owned());
                    relationship_ids.push(relationship.id.clone());
                    ctx.relationships.push(relationship);
                }
                Err(error) => ctx.warn(format!("filiation @{xref}@ ignorée : {error}")),
            }
        }
    }

    // MARR / DIV events.
    for event_node in event_nodes {
        let tag = ctx.nodes[event_node].tag.clone();
        let kind = fam_event_kind(&tag).unwrap_or(EventKind::Marriage);
        let participants: Vec<EventParticipant> = spouse_ids
            .iter()
            .map(|id| EventParticipant::new(id.clone(), ParticipantRole::Spouse))
            .collect();
        if participants.is_empty() {
            ctx.warn(format!("{tag} @{xref}@ ignoré : aucun conjoint résolu"));
            continue;
        }
        ctx.event_from_node(&xref, event_node, kind, participants, None);
    }

    // Family-level source citations attach to every relationship derived
    // from this FAM record.
    for source_xref in &fam_source_xrefs {
        for relationship_id in &relationship_ids {
            ctx.citation(
                SubjectRef::Relationship(relationship_id.clone()),
                source_xref,
            );
        }
    }
}

/// Parses GEDCOM text into domain entities. Pure: no storage, no clock.
pub fn parse(
    text: &str,
    now: DateTime<Utc>,
    import_name: &str,
) -> Result<ParsedGedcom, GedcomError> {
    if text.len() > MAX_GEDCOM_BYTES {
        return Err(GedcomError::TooLarge {
            what: "taille en octets",
            count: text.len(),
            limit: MAX_GEDCOM_BYTES,
        });
    }
    let line_count = text.lines().count();
    if line_count > MAX_GEDCOM_LINES {
        return Err(GedcomError::TooLarge {
            what: "nombre de lignes",
            count: line_count,
            limit: MAX_GEDCOM_LINES,
        });
    }
    let (raw, warnings) = parse_raw_lines(text);
    if raw.len() > MAX_GEDCOM_NODES {
        return Err(GedcomError::TooLarge {
            what: "nombre de lignes structurées",
            count: raw.len(),
            limit: MAX_GEDCOM_NODES,
        });
    }
    let (nodes, roots) = build_tree(&raw);
    // GEDCOM records live at level 0; a file without any is effectively empty.
    if !roots.iter().any(|&index| nodes[index].level == 0) {
        return Err(GedcomError::Empty);
    }

    let mut by_xref: HashMap<String, usize> = HashMap::new();
    // Level-0 records whose xref is empty or already taken: extracting them
    // would create two entities with the same identifier and fail the whole
    // import in storage.
    let mut rejected: HashSet<usize> = HashSet::new();
    let mut xref_warnings = Warnings::default();
    for (index, node) in nodes.iter().enumerate() {
        if let Some(xref) = &node.xref {
            if xref.trim().is_empty() {
                rejected.insert(index);
                push_warning(
                    &mut xref_warnings,
                    format!("enregistrement {} ignoré : identifiant @@ vide", node.tag),
                );
            } else if by_xref.contains_key(xref) {
                rejected.insert(index);
                push_warning(
                    &mut xref_warnings,
                    format!(
                        "enregistrement {} @{xref}@ ignoré : identifiant déjà utilisé",
                        node.tag
                    ),
                );
            } else {
                by_xref.insert(xref.clone(), index);
            }
        }
    }

    let mut ctx = Context {
        nodes: &nodes,
        by_xref: &by_xref,
        now,
        import_name,
        people: Vec::new(),
        events: Vec::new(),
        relationships: Vec::new(),
        sources: Vec::new(),
        assertions: Vec::new(),
        warnings: Warnings::default(),
        person_ids: HashSet::new(),
        seen_relationships: HashSet::new(),
        seen_citations: BTreeSet::new(),
        event_counts: HashMap::new(),
    };

    // SOUR records are extracted first so citations can reference them.
    let mut ordered: Vec<usize> = roots.clone();
    ordered.sort_by_key(|&index| match nodes[index].tag.as_str() {
        "SOUR" => 0,
        "INDI" => 1,
        "FAM" => 2,
        _ => 3,
    });
    ctx.warnings.merge(xref_warnings);
    for &root in &ordered {
        if rejected.contains(&root) {
            continue;
        }
        match nodes[root].tag.as_str() {
            "SOUR" => extract_source(&mut ctx, root),
            "INDI" => extract_person(&mut ctx, root),
            "FAM" => extract_family(&mut ctx, root),
            "HEAD" | "TRLR" | "SUBM" | "REPO" | "NOTE" => {}
            other => ctx.warn(format!("enregistrement « {other} » ignoré")),
        }
    }
    ctx.warnings.merge(warnings);
    let total_warnings = ctx.warnings.total;
    let mut kept_warnings = ctx.warnings.kept;
    if total_warnings > kept_warnings.len() {
        kept_warnings.push(format!(
            "… et {} autres avertissements non affichés",
            total_warnings - kept_warnings.len()
        ));
    }

    let stats = GedcomStats {
        people: ctx.people.len(),
        events: ctx.events.len(),
        relationships: ctx.relationships.len(),
        sources: ctx.sources.len(),
        assertions: ctx.assertions.len(),
        warnings: total_warnings,
    };
    Ok(ParsedGedcom {
        people: ctx.people,
        events: ctx.events,
        relationships: ctx.relationships,
        sources: ctx.sources,
        assertions: ctx.assertions,
        stats,
        warnings: kept_warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap()
    }

    const SAMPLE: &str = "0 HEAD\n1 SOUR GenDIY\n2 VERS 5.5.1\n\
0 @I1@ INDI\n1 NAME John /Doe/\n2 GIVN John\n2 SURN Doe\n1 SEX M\n\
1 BIRT\n2 DATE 12 JAN 1900\n2 PLAC Lyon, France\n\
1 DEAT\n2 DATE ABT 1980\n\
1 FAMC @F1@\n\
0 @I2@ INDI\n1 NAME Jane /Doe/\n1 SEX F\n1 FAMS @F1@\n\
0 @F1@ FAM\n1 HUSB @I1@\n1 WIFE @I2@\n1 CHIL @I3@\n\
1 MARR\n2 DATE 1925\n2 PLAC Paris\n\
0 @I3@ INDI\n1 NAME Young /Doe/\n1 SEX M\n1 FAMC @F1@\n\
0 @S1@ SOUR\n1 TITL Registre de Lyon\n1 REPO Archives municipales\n\
0 TRLR\n";

    #[test]
    fn parses_people_events_and_relationships() {
        let parsed = parse(SAMPLE, now(), "sample.ged").expect("parse");
        assert_eq!(parsed.people.len(), 3);
        assert_eq!(parsed.relationships.len(), 3); // 1 spousal + 2 parent/child
        assert_eq!(parsed.events.len(), 3); // BIRT + DEAT + MARR
        assert_eq!(parsed.sources.len(), 1);
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);

        let john = parsed
            .people
            .iter()
            .find(|person| person.display_name() == "John Doe")
            .expect("john");
        assert_eq!(john.sex, Some(Sex::Male));
        assert_eq!(john.id.as_str(), "gedcom-I1");

        let birth = parsed
            .events
            .iter()
            .find(|event| event.kind == EventKind::Birth)
            .expect("birth");
        let date = birth.date.as_ref().expect("date");
        assert_eq!(date.from.year, 1900);
        assert_eq!(date.from.month, Some(1));
        assert_eq!(date.from.day, Some(12));
        assert_eq!(date.qualifier, DateQualifier::Exact);
        assert_eq!(birth.place.as_ref().expect("place").name, "Lyon, France");

        let death = parsed
            .events
            .iter()
            .find(|event| event.kind == EventKind::Death)
            .expect("death");
        assert_eq!(
            death.date.as_ref().expect("date").qualifier,
            DateQualifier::About
        );

        let marriage = parsed
            .events
            .iter()
            .find(|event| event.kind == EventKind::Marriage)
            .expect("marriage");
        assert_eq!(marriage.participants.len(), 2);
        assert!(parsed.relationships.iter().any(|relationship| matches!(
            &relationship.kind,
            RelationshipKind::Spousal {
                kind: SpousalKind::Marriage
            }
        )));
        let parent_child: Vec<_> = parsed
            .relationships
            .iter()
            .filter(|relationship| {
                matches!(relationship.kind, RelationshipKind::ParentChild { .. })
            })
            .collect();
        assert_eq!(parent_child.len(), 2);
        assert!(parent_child.iter().all(|relationship| matches!(
            relationship.kind,
            RelationshipKind::ParentChild {
                kind: ParentChildKind::Unknown
            }
        )));
    }

    #[test]
    fn gedcom_dates_parse_qualifiers_and_ranges() {
        let about = parse_gedcom_date("ABT 1900").expect("abt");
        assert_eq!(about.qualifier, DateQualifier::About);
        assert_eq!(about.from.year, 1900);
        let between = parse_gedcom_date("BET 1900 AND 1905").expect("bet");
        assert_eq!(between.qualifier, DateQualifier::Between);
        assert_eq!(between.to.expect("end").year, 1905);
        let french = parse_gedcom_date("3 MARS 1872").expect("french");
        assert_eq!(french.from.month, Some(3));
        assert_eq!(french.from.day, Some(3));
        assert!(parse_gedcom_date("not a date").is_none());
    }

    #[test]
    fn source_citations_become_assertions() {
        let text = SAMPLE.replace(
            "1 DEAT\n2 DATE ABT 1980",
            "1 DEAT\n2 DATE ABT 1980\n2 SOUR @S1@",
        );
        let parsed = parse(&text, now(), "sample.ged").expect("parse");
        assert_eq!(parsed.assertions.len(), 1);
        let assertion = &parsed.assertions[0];
        assert_eq!(assertion.status, AssertionStatus::Documented);
        assert_eq!(assertion.source_ids.len(), 1);
        assert_eq!(assertion.source_ids[0].as_str(), "gedcom-S1");
        assert!(matches!(assertion.subject, SubjectRef::Event(_)));
    }

    #[test]
    fn dangling_pointers_warn_instead_of_failing() {
        let text =
            "0 @I1@ INDI\n1 NAME A /B/\n1 FAMC @F9@\n0 @F9@ FAM\n1 HUSB @I404@\n1 CHIL @I1@\n";
        let parsed = parse(text, now(), "broken.ged").expect("parse");
        assert_eq!(parsed.people.len(), 1);
        assert_eq!(parsed.relationships.len(), 0);
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.contains("I404"))
        );
    }

    #[test]
    fn empty_input_is_an_error() {
        assert!(matches!(parse("", now(), "x"), Err(GedcomError::Empty)));
        assert!(matches!(
            parse("1 NAME No Level Zero\n", now(), "x"),
            Err(GedcomError::Empty)
        ));
    }

    #[test]
    fn pedi_even_notes_and_repositories_are_imported() {
        let text = "0 HEAD\n\
0 @N1@ NOTE Relevé écrit en marge.\n\
0 @R1@ REPO\n\
1 NAME Archives départementales d'Oise\n\
0 @S1@ SOUR\n1 TITL Registre paroissial\n1 REPO @R1@\n\
0 @I1@ INDI\n\
1 NAME John /Doe/\n\
1 NOTE @N1@\n\
1 EVEN Service militaire sous les drapeaux\n\
2 TYPE military_service\n2 DATE 1914\n\
0 @I2@ INDI\n\
1 NAME Jane /Doe/\n\
0 @F1@ FAM\n\
1 HUSB @I1@\n1 WIFE @I2@\n\
1 CHIL @I3@\n2 PEDI adopted\n\
0 @I3@ INDI\n\
1 NAME Adopted /Doe/\n\
0 TRLR\n";
        let parsed = parse(text, now(), "subset.ged").expect("parse");
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);

        let john = &parsed.people[0];
        assert_eq!(john.notes.as_deref(), Some("Relevé écrit en marge."));

        assert_eq!(parsed.sources.len(), 1);
        assert_eq!(
            parsed.sources[0].repository.as_deref(),
            Some("Archives départementales d'Oise")
        );

        let military = parsed
            .events
            .iter()
            .find(|event| matches!(&event.kind, EventKind::Custom(label) if label == "military_service"))
            .expect("typed EVEN");
        assert_eq!(military.date.as_ref().expect("date").from.year, 1914);
        assert!(
            military
                .description
                .as_deref()
                .is_some_and(|description| description.contains("sous les drapeaux"))
        );

        let filiation = parsed
            .relationships
            .iter()
            .find(|relationship| matches!(relationship.kind, RelationshipKind::ParentChild { .. }))
            .expect("filiation");
        match &filiation.kind {
            RelationshipKind::ParentChild { kind } => assert_eq!(kind, &ParentChildKind::Adoptive),
            other => panic!("expected a filiation, got {other:?}"),
        }
    }

    #[test]
    fn continuation_lines_merge_into_values() {
        let text = "0 @I1@ INDI\n1 NAME A /B/\n1 NOTE first line\n  second line\n";
        let parsed = parse(text, now(), "x").expect("parse");
        let person = &parsed.people[0];
        assert_eq!(person.notes.as_deref(), Some("first line second line"));
    }

    #[test]
    fn derived_identifiers_do_not_shift_when_the_file_grows() {
        let before = "0 @I1@ INDI\n1 NAME A /B/\n1 DEAT\n2 DATE 1950\n0 @I2@ INDI\n1 NAME C /B/\n1 DEAT\n2 DATE 1980\n0 @F1@ FAM\n1 HUSB @I1@\n1 CHIL @I2@\n";
        let after = "0 @I0@ INDI\n1 NAME Z /B/\n1 BIRT\n2 DATE 1800\n0 @I1@ INDI\n1 NAME A /B/\n1 BIRT\n2 DATE 1900\n1 DEAT\n2 DATE 1950\n0 @I2@ INDI\n1 NAME C /B/\n1 DEAT\n2 DATE 1980\n0 @F0@ FAM\n1 HUSB @I0@\n1 CHIL @I1@\n0 @F1@ FAM\n1 HUSB @I1@\n1 CHIL @I2@\n";
        let before = parse(before, now(), "a").expect("parse");
        let after = parse(after, now(), "a").expect("parse");
        for event in &before.events {
            let same = after
                .events
                .iter()
                .find(|candidate| candidate.id == event.id)
                .expect("an existing event keeps its identifier");
            assert_eq!(same.kind, event.kind);
            assert_eq!(same.date, event.date);
            assert_eq!(same.participants, event.participants);
        }
        assert_eq!(before.events[0].id.as_str(), "gedcom-I1-DEAT-1");
        for relationship in &before.relationships {
            let same = after
                .relationships
                .iter()
                .find(|candidate| candidate.id == relationship.id)
                .expect("an existing relationship keeps its identifier");
            assert_eq!(same.participants, relationship.participants);
        }
    }

    #[test]
    fn a_couple_is_deduplicated_whatever_the_spouse_order() {
        let text = "0 @I1@ INDI\n1 NAME A /B/\n0 @I2@ INDI\n1 NAME C /D/\n0 @F1@ FAM\n1 HUSB @I1@\n1 WIFE @I2@\n0 @F2@ FAM\n1 HUSB @I2@\n1 WIFE @I1@\n";
        let parsed = parse(text, now(), "a").expect("parse");
        assert_eq!(parsed.relationships.len(), 1);
    }

    #[test]
    fn cont_is_a_line_break_conc_a_raw_concatenation_and_at_signs_are_unescaped() {
        let text = "0 @I1@ INDI\n1 NAME A /B/\n1 NOTE fils de Jean\n2 CONC  Dupont, voir @@I1@@\n2 CONT\n2 CONT fin\n";
        let parsed = parse(text, now(), "x").expect("parse");
        assert_eq!(
            parsed.people[0].notes.as_deref(),
            Some("fils de Jean Dupont, voir @I1@\n\nfin")
        );
    }

    #[test]
    fn duplicate_family_links_are_emitted_once() {
        let text = "0 @I1@ INDI\n1 NAME A /B/\n0 @I2@ INDI\n1 NAME C /D/\n\
0 @F1@ FAM\n1 HUSB @I1@\n1 WIFE @I2@\n\
0 @F2@ FAM\n1 HUSB @I1@\n1 WIFE @I2@\n";
        let parsed = parse(text, now(), "x").expect("parse");
        assert_eq!(parsed.relationships.len(), 1);
    }
    #[test]
    fn parser_rejects_oversized_or_pathological_inputs_before_extraction() {
        let too_many_lines = format!(
            "0 HEAD
{}",
            "1 X
"
            .repeat(MAX_GEDCOM_LINES)
        );
        let error = parse(&too_many_lines, now(), "huge.ged").expect_err("must fail");
        assert!(matches!(error, GedcomError::TooLarge { .. }));

        let mut no_level_zero = String::from(
            "1 NAME Sans racine
2 CONT suite
",
        );
        no_level_zero.push_str(
            "1 AUTRE encore
",
        );
        let error = parse(&no_level_zero, now(), "bad.ged").expect_err("must fail");
        assert!(matches!(error, GedcomError::Empty));
    }

    #[test]
    fn malformed_lines_are_reported_with_line_numbers_without_stopping() {
        let text = "0 HEAD
??? invalide
0 @I1@ INDI
1 NAME Jean /Test/
0 TRLR
";
        let parsed = parse(text, now(), "malformed.ged").expect("parse");
        assert_eq!(parsed.people.len(), 1);
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| warning.contains("ligne 2") && warning.contains("niveau absent"))
        );
    }

    #[test]
    fn duplicate_and_empty_xrefs_are_warnings_not_duplicate_entities() {
        let text = "0 @I1@ INDI\n1 NAME A /B/\n0 @I1@ INDI\n1 NAME Doublon /B/\n0 @@ INDI\n1 NAME Vide /B/\n";
        let parsed = parse(text, now(), "x").expect("parse");
        assert_eq!(parsed.people.len(), 1);
        assert_eq!(parsed.people[0].display_name(), "A B");
        assert_eq!(parsed.stats.warnings, 2, "{:?}", parsed.warnings);
    }

    #[test]
    fn the_warning_total_is_reported_beyond_the_retained_list() {
        let mut text = String::from("0 @I1@ INDI\n1 NAME A /B/\n");
        for _ in 0..(MAX_WARNINGS + 25) {
            text.push_str("??? invalide\n");
        }
        let parsed = parse(&text, now(), "x").expect("parse");
        assert_eq!(parsed.stats.warnings, MAX_WARNINGS + 25);
        assert_eq!(parsed.warnings.len(), MAX_WARNINGS + 1);
        assert!(
            parsed
                .warnings
                .last()
                .expect("summary")
                .contains("25 autres")
        );
    }

    #[test]
    fn losses_that_used_to_be_silent_are_reported() {
        let long_place = "x".repeat(600);
        let text = format!(
            "0 @I1@ INDI\n1 NAME A /B/\n1 FAMC @F9@\n1 BIRT\n2 DATE 12 JAN 99\n2 PLAC {long_place}\n"
        );
        let parsed = parse(&text, now(), "x").expect("parse");
        let all = parsed.warnings.join("\n");
        assert!(all.contains("FAMC @F9@ introuvable"), "{all}");
        assert!(all.contains("lieu ignoré"), "{all}");
        assert!(all.contains("date GEDCOM non reconnue"), "{all}");
        assert!(
            parsed.events[0].date.is_none(),
            "a two-digit year is not the year 99"
        );
    }
}
