use crate::SEARCH_INDEX_VERSION;
use chrono::{DateTime, Utc};
use genea_domain::{
    Assertion, Event, Media, MediaTarget, Person, Relationship, Source, SubjectRef,
};
use genea_storage_api::{Result, StorageError, WriteOp};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use crate::convert::{db_error, normalize, time_text};

pub fn apply(transaction: &Transaction<'_>, operation: &WriteOp) -> Result<()> {
    match operation {
        WriteOp::InsertPerson(person) => insert_person(transaction, person),
        WriteOp::UpdatePerson {
            person,
            expected_revision,
        } => update_person(transaction, person, *expected_revision),
        WriteOp::DeletePerson {
            id,
            expected_revision,
        } => delete_person(transaction, id.as_str(), *expected_revision),
        WriteOp::InsertEvent(event) => insert_event(transaction, event),
        WriteOp::UpdateEvent {
            event,
            expected_revision,
        } => update_event(transaction, event, *expected_revision),
        WriteOp::DeleteEvent {
            id,
            expected_revision,
        } => delete_event(transaction, id.as_str(), *expected_revision),
        WriteOp::InsertRelationship(relationship) => insert_relationship(transaction, relationship),
        WriteOp::UpdateRelationship {
            relationship,
            expected_revision,
        } => update_relationship(transaction, relationship, *expected_revision),
        WriteOp::DeleteRelationship {
            id,
            expected_revision,
        } => delete_relationship(transaction, id.as_str(), *expected_revision),
        WriteOp::InsertSource(source) => insert_source(transaction, source),
        WriteOp::UpdateSource {
            source,
            expected_revision,
        } => update_source(transaction, source, *expected_revision),
        WriteOp::DeleteSource {
            id,
            expected_revision,
        } => delete_source(transaction, id.as_str(), *expected_revision),
        WriteOp::InsertAssertion(assertion) => insert_assertion(transaction, assertion),
        WriteOp::UpdateAssertion {
            assertion,
            expected_revision,
        } => update_assertion(transaction, assertion, *expected_revision),
        WriteOp::DeleteAssertion {
            id,
            expected_revision,
        } => delete_assertion(transaction, id.as_str(), *expected_revision),
        WriteOp::InsertMedia(media) => insert_media(transaction, media),
        WriteOp::UpdateMedia {
            media,
            expected_revision,
        } => update_media(transaction, media, *expected_revision),
        WriteOp::DeleteMedia {
            id,
            expected_revision,
        } => delete_media(transaction, id.as_str(), *expected_revision),
        WriteOp::LinkMedia { media_id, target } => {
            ensure_exists(transaction, "media", media_id.as_str(), "media")?;
            ensure_target_exists(transaction, target)?;
            transaction
                .execute(
                    "INSERT OR IGNORE INTO media_links(media_id, target_kind, target_id)
                     VALUES (?1, ?2, ?3)",
                    params![media_id.as_str(), target.kind(), target.id()],
                )
                .map_err(db_error)?;
            Ok(())
        }
        WriteOp::UnlinkMedia { media_id, target } => {
            transaction
                .execute(
                    "DELETE FROM media_links
                     WHERE media_id = ?1 AND target_kind = ?2 AND target_id = ?3",
                    params![media_id.as_str(), target.kind(), target.id()],
                )
                .map_err(db_error)?;
            Ok(())
        }
    }
}

fn insert_person(transaction: &Transaction<'_>, person: &Person) -> Result<()> {
    person
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    let search_text = normalize(&person_search_text(person));
    transaction
        .execute(
            "INSERT INTO people(id, primary_name, search_text, sex, payload,
                                created_at, updated_at, revision, archived_at, archive_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                person.id.as_str(),
                person.display_name(),
                search_text,
                person.sex.as_ref().map(genea_domain::Sex::code),
                payload(person)?,
                time_text(person.created_at),
                time_text(person.updated_at),
                sql_revision(person.revision)?,
                optional_time_text(person.archived_at.as_ref()),
                person.archive_reason.as_deref(),
            ],
        )
        .map_err(db_error)?;
    write_names(transaction, person)
}

fn update_person(
    transaction: &Transaction<'_>,
    person: &Person,
    expected_revision: u64,
) -> Result<()> {
    person
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    ensure_next_revision(person.revision, expected_revision, "person")?;
    let changed = transaction
        .execute(
            "UPDATE people SET primary_name = ?2, search_text = ?3, sex = ?4, payload = ?5,
                               updated_at = ?6, revision = ?7, archived_at = ?8, archive_reason = ?9
             WHERE id = ?1 AND revision = ?10",
            params![
                person.id.as_str(),
                person.display_name(),
                normalize(&person_search_text(person)),
                person.sex.as_ref().map(genea_domain::Sex::code),
                payload(person)?,
                time_text(person.updated_at),
                sql_revision(person.revision)?,
                optional_time_text(person.archived_at.as_ref()),
                person.archive_reason.as_deref(),
                sql_revision(expected_revision)?,
            ],
        )
        .map_err(db_error)?;
    if changed == 0 {
        return stale_or_missing(transaction, "people", person.id.as_str(), "person");
    }
    transaction
        .execute(
            "DELETE FROM person_names WHERE person_id = ?1",
            params![person.id.as_str()],
        )
        .map_err(db_error)?;
    write_names(transaction, person)
}

fn write_names(transaction: &Transaction<'_>, person: &Person) -> Result<()> {
    for (position, name) in person.names.iter().enumerate() {
        transaction
            .execute(
                "INSERT INTO person_names(person_id, position, value, normalized, kind, is_primary)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    person.id.as_str(),
                    i64::try_from(position).unwrap_or(i64::MAX),
                    name.value,
                    normalize(&name.value),
                    name.kind.code(),
                    i64::from(name.is_primary),
                ],
            )
            .map_err(db_error)?;
    }
    Ok(())
}

fn insert_event(transaction: &Transaction<'_>, event: &Event) -> Result<()> {
    event
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    transaction
        .execute(
            "INSERT INTO events(id, kind, date_sort, place_text, search_text, payload,
                                created_at, updated_at, revision, archived_at, archive_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                event.id.as_str(),
                event.kind.code(),
                event
                    .date
                    .as_ref()
                    .map(genea_domain::GenealogicalDate::sort_key),
                event.place.as_ref().map(genea_domain::Place::display),
                normalize(&event_search_text(event)),
                payload(event)?,
                time_text(event.created_at),
                time_text(event.updated_at),
                sql_revision(event.revision)?,
                optional_time_text(event.archived_at.as_ref()),
                event.archive_reason.as_deref(),
            ],
        )
        .map_err(db_error)?;
    write_event_participants(transaction, event)
}

fn update_event(
    transaction: &Transaction<'_>,
    event: &Event,
    expected_revision: u64,
) -> Result<()> {
    event
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    ensure_next_revision(event.revision, expected_revision, "event")?;
    let changed = transaction
        .execute(
            "UPDATE events SET kind = ?2, date_sort = ?3, place_text = ?4, search_text = ?5,
                               payload = ?6, updated_at = ?7, revision = ?8,
                               archived_at = ?9, archive_reason = ?10
             WHERE id = ?1 AND revision = ?11",
            params![
                event.id.as_str(),
                event.kind.code(),
                event
                    .date
                    .as_ref()
                    .map(genea_domain::GenealogicalDate::sort_key),
                event.place.as_ref().map(genea_domain::Place::display),
                normalize(&event_search_text(event)),
                payload(event)?,
                time_text(event.updated_at),
                sql_revision(event.revision)?,
                optional_time_text(event.archived_at.as_ref()),
                event.archive_reason.as_deref(),
                sql_revision(expected_revision)?,
            ],
        )
        .map_err(db_error)?;
    if changed == 0 {
        return stale_or_missing(transaction, "events", event.id.as_str(), "event");
    }
    transaction
        .execute(
            "DELETE FROM event_participants WHERE event_id = ?1",
            params![event.id.as_str()],
        )
        .map_err(db_error)?;
    write_event_participants(transaction, event)
}

fn write_event_participants(transaction: &Transaction<'_>, event: &Event) -> Result<()> {
    for participant in &event.participants {
        transaction
            .execute(
                "INSERT INTO event_participants(event_id, person_id, role)
                 VALUES (?1, ?2, ?3)",
                params![
                    event.id.as_str(),
                    participant.person_id.as_str(),
                    participant.role.code()
                ],
            )
            .map_err(db_error)?;
    }
    Ok(())
}

fn insert_relationship(transaction: &Transaction<'_>, relationship: &Relationship) -> Result<()> {
    relationship
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    transaction
        .execute(
            "INSERT INTO relationships(id, kind, search_text, payload, created_at, updated_at, revision,
                                      archived_at, archive_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                relationship.id.as_str(),
                relationship.kind.code(),
                normalize(&relationship_search_text(relationship)),
                payload(relationship)?,
                time_text(relationship.created_at),
                time_text(relationship.updated_at),
                sql_revision(relationship.revision)?,
                optional_time_text(relationship.archived_at.as_ref()),
                relationship.archive_reason.as_deref(),
            ],
        )
        .map_err(db_error)?;
    write_relationship_participants(transaction, relationship)
}

fn update_relationship(
    transaction: &Transaction<'_>,
    relationship: &Relationship,
    expected_revision: u64,
) -> Result<()> {
    relationship
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    ensure_next_revision(relationship.revision, expected_revision, "relationship")?;
    let changed = transaction
        .execute(
            "UPDATE relationships SET kind = ?2, search_text = ?3, payload = ?4,
                                      updated_at = ?5, revision = ?6,
                                      archived_at = ?7, archive_reason = ?8
             WHERE id = ?1 AND revision = ?9",
            params![
                relationship.id.as_str(),
                relationship.kind.code(),
                normalize(&relationship_search_text(relationship)),
                payload(relationship)?,
                time_text(relationship.updated_at),
                sql_revision(relationship.revision)?,
                optional_time_text(relationship.archived_at.as_ref()),
                relationship.archive_reason.as_deref(),
                sql_revision(expected_revision)?,
            ],
        )
        .map_err(db_error)?;
    if changed == 0 {
        return stale_or_missing(
            transaction,
            "relationships",
            relationship.id.as_str(),
            "relationship",
        );
    }
    transaction
        .execute(
            "DELETE FROM relationship_participants WHERE relationship_id = ?1",
            params![relationship.id.as_str()],
        )
        .map_err(db_error)?;
    write_relationship_participants(transaction, relationship)
}

fn write_relationship_participants(
    transaction: &Transaction<'_>,
    relationship: &Relationship,
) -> Result<()> {
    for participant in &relationship.participants {
        transaction
            .execute(
                "INSERT INTO relationship_participants(relationship_id, person_id, role)
                 VALUES (?1, ?2, ?3)",
                params![
                    relationship.id.as_str(),
                    participant.person_id.as_str(),
                    participant.role.code()
                ],
            )
            .map_err(db_error)?;
    }
    Ok(())
}

fn insert_source(transaction: &Transaction<'_>, source: &Source) -> Result<()> {
    source
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    transaction
        .execute(
            "INSERT INTO sources(id, kind, title, search_text, payload, created_at, updated_at, revision,
                                archived_at, archive_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                source.id.as_str(),
                source.kind.code(),
                source.title,
                normalize(&source_search_text(source)),
                payload(source)?,
                time_text(source.created_at),
                time_text(source.updated_at),
                sql_revision(source.revision)?,
                optional_time_text(source.archived_at.as_ref()),
                source.archive_reason.as_deref(),
            ],
        )
        .map_err(db_error)?;
    Ok(())
}

fn update_source(
    transaction: &Transaction<'_>,
    source: &Source,
    expected_revision: u64,
) -> Result<()> {
    source
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    ensure_next_revision(source.revision, expected_revision, "source")?;
    let changed = transaction
        .execute(
            "UPDATE sources SET kind = ?2, title = ?3, search_text = ?4, payload = ?5,
                                updated_at = ?6, revision = ?7, archived_at = ?8, archive_reason = ?9
             WHERE id = ?1 AND revision = ?10",
            params![
                source.id.as_str(),
                source.kind.code(),
                source.title,
                normalize(&source_search_text(source)),
                payload(source)?,
                time_text(source.updated_at),
                sql_revision(source.revision)?,
                optional_time_text(source.archived_at.as_ref()),
                source.archive_reason.as_deref(),
                sql_revision(expected_revision)?,
            ],
        )
        .map_err(db_error)?;
    if changed == 0 {
        return stale_or_missing(transaction, "sources", source.id.as_str(), "source");
    }
    Ok(())
}

fn insert_assertion(transaction: &Transaction<'_>, assertion: &Assertion) -> Result<()> {
    assertion
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    ensure_subject_exists(transaction, &assertion.subject)?;
    transaction
        .execute(
            "INSERT INTO assertions(id, subject_kind, subject_id, status, search_text,
                                    payload, created_at, updated_at, revision,
                                    archived_at, archive_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                assertion.id.as_str(),
                assertion.subject.kind(),
                assertion.subject.id(),
                assertion.status.as_str(),
                normalize(&assertion_search_text(assertion)),
                payload(assertion)?,
                time_text(assertion.created_at),
                time_text(assertion.updated_at),
                sql_revision(assertion.revision)?,
                optional_time_text(assertion.archived_at.as_ref()),
                assertion.archive_reason.as_deref(),
            ],
        )
        .map_err(db_error)?;
    write_assertion_sources(transaction, assertion)
}

fn update_assertion(
    transaction: &Transaction<'_>,
    assertion: &Assertion,
    expected_revision: u64,
) -> Result<()> {
    assertion
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    ensure_subject_exists(transaction, &assertion.subject)?;
    ensure_next_revision(assertion.revision, expected_revision, "assertion")?;
    let changed = transaction
        .execute(
            "UPDATE assertions SET subject_kind = ?2, subject_id = ?3, status = ?4,
                                   search_text = ?5, payload = ?6, updated_at = ?7, revision = ?8,
                                   archived_at = ?9, archive_reason = ?10
             WHERE id = ?1 AND revision = ?11",
            params![
                assertion.id.as_str(),
                assertion.subject.kind(),
                assertion.subject.id(),
                assertion.status.as_str(),
                normalize(&assertion_search_text(assertion)),
                payload(assertion)?,
                time_text(assertion.updated_at),
                sql_revision(assertion.revision)?,
                optional_time_text(assertion.archived_at.as_ref()),
                assertion.archive_reason.as_deref(),
                sql_revision(expected_revision)?,
            ],
        )
        .map_err(db_error)?;
    if changed == 0 {
        return stale_or_missing(
            transaction,
            "assertions",
            assertion.id.as_str(),
            "assertion",
        );
    }
    transaction
        .execute(
            "DELETE FROM assertion_sources WHERE assertion_id = ?1",
            params![assertion.id.as_str()],
        )
        .map_err(db_error)?;
    write_assertion_sources(transaction, assertion)
}

fn write_assertion_sources(transaction: &Transaction<'_>, assertion: &Assertion) -> Result<()> {
    for source_id in &assertion.source_ids {
        transaction
            .execute(
                "INSERT INTO assertion_sources(assertion_id, source_id) VALUES (?1, ?2)",
                params![assertion.id.as_str(), source_id.as_str()],
            )
            .map_err(db_error)?;
    }
    Ok(())
}

fn insert_media(transaction: &Transaction<'_>, media: &Media) -> Result<()> {
    media
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    transaction
        .execute(
            "INSERT INTO media(id, kind, mime_type, file_name, content_hash, byte_size,
                               search_text, payload, created_at, updated_at, revision,
                               archived_at, archive_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                media.id.as_str(),
                media.kind.code(),
                media.mime_type,
                media.file_name,
                media.content_hash,
                i64::try_from(media.byte_size).unwrap_or(i64::MAX),
                normalize(&media_search_text(media)),
                payload(media)?,
                time_text(media.created_at),
                time_text(media.updated_at),
                sql_revision(media.revision)?,
                optional_time_text(media.archived_at.as_ref()),
                media.archive_reason.as_deref(),
            ],
        )
        .map_err(db_error)?;
    Ok(())
}

fn update_media(
    transaction: &Transaction<'_>,
    media: &Media,
    expected_revision: u64,
) -> Result<()> {
    media
        .validate()
        .map_err(|error| StorageError::invalid(error.to_string()))?;
    ensure_next_revision(media.revision, expected_revision, "media")?;
    let changed = transaction
        .execute(
            "UPDATE media SET kind = ?2, file_name = ?3, search_text = ?4, payload = ?5,
                              updated_at = ?6, revision = ?7, archived_at = ?8, archive_reason = ?9
             WHERE id = ?1 AND revision = ?10",
            params![
                media.id.as_str(),
                media.kind.code(),
                media.file_name,
                normalize(&media_search_text(media)),
                payload(media)?,
                time_text(media.updated_at),
                sql_revision(media.revision)?,
                optional_time_text(media.archived_at.as_ref()),
                media.archive_reason.as_deref(),
                sql_revision(expected_revision)?,
            ],
        )
        .map_err(db_error)?;
    if changed == 0 {
        return stale_or_missing(transaction, "media", media.id.as_str(), "media");
    }
    Ok(())
}

// Assertions and media links use polymorphic textual references rather than
// ordinary foreign keys. Check them inside the deletion transaction itself:
// an application-level preflight scan alone would be vulnerable to a concurrent
// writer inserting a reference between the scan and the commit.
fn ensure_no_assertion_subject(transaction: &Transaction<'_>, kind: &str, id: &str) -> Result<()> {
    let count = transaction
        .query_row(
            "SELECT COUNT(*) FROM assertions WHERE subject_kind = ?1 AND subject_id = ?2",
            params![kind, id],
            |row| row.get::<_, i64>(0),
        )
        .map_err(db_error)?;
    if count > 0 {
        return Err(StorageError::conflict(format!(
            "{kind} {id} is still the subject of {count} assertion(s)"
        )));
    }
    Ok(())
}

fn ensure_no_media_target(transaction: &Transaction<'_>, kind: &str, id: &str) -> Result<()> {
    let count = transaction
        .query_row(
            "SELECT COUNT(*) FROM media_links WHERE target_kind = ?1 AND target_id = ?2",
            params![kind, id],
            |row| row.get::<_, i64>(0),
        )
        .map_err(db_error)?;
    if count > 0 {
        return Err(StorageError::conflict(format!(
            "{kind} {id} is still the target of {count} media link(s)"
        )));
    }
    Ok(())
}

fn delete_person(transaction: &Transaction<'_>, id: &str, expected_revision: u64) -> Result<()> {
    ensure_no_assertion_subject(transaction, "person", id)?;
    ensure_no_media_target(transaction, "person", id)?;
    delete_entity(transaction, "people", id, "person", expected_revision)
}

fn delete_event(transaction: &Transaction<'_>, id: &str, expected_revision: u64) -> Result<()> {
    ensure_no_assertion_subject(transaction, "event", id)?;
    ensure_no_media_target(transaction, "event", id)?;
    delete_entity(transaction, "events", id, "event", expected_revision)
}

fn delete_relationship(
    transaction: &Transaction<'_>,
    id: &str,
    expected_revision: u64,
) -> Result<()> {
    ensure_no_assertion_subject(transaction, "relationship", id)?;
    delete_entity(
        transaction,
        "relationships",
        id,
        "relationship",
        expected_revision,
    )
}

fn delete_source(transaction: &Transaction<'_>, id: &str, expected_revision: u64) -> Result<()> {
    ensure_no_media_target(transaction, "source", id)?;
    delete_entity(transaction, "sources", id, "source", expected_revision)
}

fn delete_assertion(transaction: &Transaction<'_>, id: &str, expected_revision: u64) -> Result<()> {
    ensure_no_media_target(transaction, "assertion", id)?;
    delete_entity(
        transaction,
        "assertions",
        id,
        "assertion",
        expected_revision,
    )
}

fn delete_media(transaction: &Transaction<'_>, id: &str, expected_revision: u64) -> Result<()> {
    ensure_no_assertion_subject(transaction, "media", id)?;
    delete_entity(transaction, "media", id, "media", expected_revision)
}

fn delete_entity(
    transaction: &Transaction<'_>,
    table: &'static str,
    id: &str,
    kind: &'static str,
    expected_revision: u64,
) -> Result<()> {
    // Physical deletion is a purge of the trash: a live row is never deleted,
    // whatever the caller. This is a storage guarantee, not a convention of
    // the application service.
    let changed = transaction
        .execute(
            &format!(
                "DELETE FROM {table}
                 WHERE id = ?1 AND revision = ?2 AND archived_at IS NOT NULL"
            ),
            params![id, sql_revision(expected_revision)?],
        )
        .map_err(db_error)?;
    if changed == 0 {
        let live_at_revision: bool = transaction
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM {table}
                                   WHERE id = ?1 AND revision = ?2 AND archived_at IS NULL)"
                ),
                params![id, sql_revision(expected_revision)?],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        if live_at_revision {
            return Err(StorageError::Conflict(format!(
                "{kind} {id} must be archived before it can be purged"
            )));
        }
        return stale_or_missing(transaction, table, id, kind);
    }
    Ok(())
}

fn stale_or_missing(
    transaction: &Transaction<'_>,
    table: &'static str,
    id: &str,
    kind: &'static str,
) -> Result<()> {
    ensure_exists(transaction, table, id, kind)?;
    Err(StorageError::Conflict(format!(
        "{kind} {id} was modified by another writer"
    )))
}

/// `SQLite` integers are signed: a revision beyond `i64::MAX` cannot be
/// represented. It is unreachable in practice (one increment per write) but
/// the conversion stays explicit instead of wrapping.
fn sql_revision(revision: u64) -> Result<i64> {
    i64::try_from(revision)
        .map_err(|_| StorageError::invalid(format!("revision {revision} is out of range")))
}

fn ensure_next_revision(new_revision: u64, expected_revision: u64, kind: &str) -> Result<()> {
    if new_revision != expected_revision.saturating_add(1) {
        return Err(StorageError::invalid(format!(
            "{kind} revision {new_revision} does not follow expected revision {expected_revision}"
        )));
    }
    Ok(())
}

fn ensure_exists(
    transaction: &Transaction<'_>,
    table: &'static str,
    id: &str,
    kind: &'static str,
) -> Result<()> {
    let exists: i64 = transaction
        .query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE id = ?1"),
            params![id],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    if exists == 0 {
        return Err(StorageError::not_found(kind, id));
    }
    Ok(())
}

fn ensure_subject_exists(transaction: &Transaction<'_>, subject: &SubjectRef) -> Result<()> {
    let (table, kind) = match subject {
        SubjectRef::Person(_) => ("people", "person"),
        SubjectRef::Event(_) => ("events", "event"),
        SubjectRef::Relationship(_) => ("relationships", "relationship"),
        SubjectRef::Media(_) => ("media", "media"),
    };
    ensure_exists(transaction, table, subject.id(), kind)
}

fn ensure_target_exists(transaction: &Transaction<'_>, target: &MediaTarget) -> Result<()> {
    let (table, kind) = match target {
        MediaTarget::Person(_) => ("people", "person"),
        MediaTarget::Event(_) => ("events", "event"),
        MediaTarget::Source(_) => ("sources", "source"),
        MediaTarget::Assertion(_) => ("assertions", "assertion"),
    };
    ensure_exists(transaction, table, target.id(), kind)
}

fn optional_time_text(value: Option<&DateTime<Utc>>) -> Option<String> {
    value.map(|time| time_text(*time))
}

fn payload<T: serde::Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|error| StorageError::Serialization(error.to_string()))
}

fn person_search_text(person: &Person) -> String {
    let mut values = person
        .names
        .iter()
        .map(|name| name.value.clone())
        .collect::<Vec<_>>();
    if let Some(notes) = &person.notes {
        values.push(notes.clone());
    }
    values.push(person.id.to_string());
    values.join(" ")
}

fn event_search_text(event: &Event) -> String {
    let mut values = vec![
        event.kind.label_fr(),
        event.kind.code(),
        event.id.to_string(),
    ];
    if let Some(place) = &event.place {
        values.push(place.display());
    }
    if let Some(date) = &event.date {
        values.push(date.to_string());
    }
    if let Some(description) = &event.description {
        values.push(description.clone());
    }
    values.join(" ")
}

fn relationship_search_text(relationship: &Relationship) -> String {
    let mut values = vec![
        relationship.kind.label_fr(),
        relationship.kind.code(),
        relationship.id.to_string(),
    ];
    if let Some(notes) = &relationship.notes {
        values.push(notes.clone());
    }
    values.join(" ")
}

fn source_search_text(source: &Source) -> String {
    let mut values = vec![
        source.title.clone(),
        source.kind.label_fr(),
        source.id.to_string(),
    ];
    for value in [
        &source.archive_reference,
        &source.repository,
        &source.description,
        &source.consultation_notes,
    ]
    .into_iter()
    .flatten()
    {
        values.push(value.clone());
    }
    values.join(" ")
}

fn assertion_search_text(assertion: &Assertion) -> String {
    let mut values = vec![
        assertion.proposition.clone(),
        assertion.status.label_fr().to_owned(),
        assertion.id.to_string(),
    ];
    if let Some(author) = &assertion.author {
        values.push(author.clone());
    }
    values.join(" ")
}

fn media_search_text(media: &Media) -> String {
    let mut values = vec![
        media.file_name.clone(),
        media.kind.label_fr(),
        media.id.to_string(),
    ];
    if let Some(caption) = &media.caption {
        values.push(caption.clone());
    }
    values.join(" ")
}

/// Recomputes every derived column from the stored payloads, in one
/// transaction and without touching revisions, timestamps or the audit log.
/// Returns the number of rows rebuilt per table.
pub fn reindex_all(connection: &mut Connection) -> Result<genea_storage_api::ReindexReport> {
    use genea_storage_api::ReindexReport;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    let mut report = ReindexReport::default();

    let rows: Vec<(String, String)> = {
        let mut statement = transaction
            .prepare("SELECT id, payload FROM people")
            .map_err(db_error)?;
        statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?
    };
    for (id, payload) in rows {
        let person: Person = crate::convert::parse_json(&payload)?;
        transaction
            .execute(
                "UPDATE people SET primary_name = ?2, search_text = ?3, sex = ?4 WHERE id = ?1",
                params![
                    id,
                    person.display_name(),
                    normalize(&person_search_text(&person)),
                    person.sex.as_ref().map(genea_domain::Sex::code),
                ],
            )
            .map_err(db_error)?;
        transaction
            .execute("DELETE FROM person_names WHERE person_id = ?1", params![id])
            .map_err(db_error)?;
        write_names(&transaction, &person)?;
        report.people += 1;
    }

    reindex_table::<Event>(
        &transaction,
        "events",
        "UPDATE events SET kind = ?2, date_sort = ?3, place_text = ?4, search_text = ?5 WHERE id = ?1",
        |event| {
            vec![
                Box::new(event.kind.code()) as Box<dyn rusqlite::types::ToSql>,
                Box::new(
                    event
                        .date
                        .as_ref()
                        .map(genea_domain::GenealogicalDate::sort_key),
                ),
                Box::new(event.place.as_ref().map(genea_domain::Place::display)),
                Box::new(normalize(&event_search_text(event))),
            ]
        },
        &mut report.events,
    )?;
    reindex_table::<Relationship>(
        &transaction,
        "relationships",
        "UPDATE relationships SET kind = ?2, search_text = ?3 WHERE id = ?1",
        |relationship| {
            vec![
                Box::new(relationship.kind.code()) as Box<dyn rusqlite::types::ToSql>,
                Box::new(normalize(&relationship_search_text(relationship))),
            ]
        },
        &mut report.relationships,
    )?;
    reindex_table::<Source>(
        &transaction,
        "sources",
        "UPDATE sources SET kind = ?2, title = ?3, search_text = ?4 WHERE id = ?1",
        |source| {
            vec![
                Box::new(source.kind.code()) as Box<dyn rusqlite::types::ToSql>,
                Box::new(source.title.clone()),
                Box::new(normalize(&source_search_text(source))),
            ]
        },
        &mut report.sources,
    )?;
    reindex_table::<Assertion>(
        &transaction,
        "assertions",
        "UPDATE assertions SET subject_kind = ?2, subject_id = ?3, status = ?4, search_text = ?5 WHERE id = ?1",
        |assertion| {
            vec![
                Box::new(assertion.subject.kind().to_owned()) as Box<dyn rusqlite::types::ToSql>,
                Box::new(assertion.subject.id().to_owned()),
                Box::new(assertion.status.as_str().to_owned()),
                Box::new(normalize(&assertion_search_text(assertion))),
            ]
        },
        &mut report.assertions,
    )?;
    reindex_table::<Media>(
        &transaction,
        "media",
        "UPDATE media SET kind = ?2, mime_type = ?3, file_name = ?4, content_hash = ?5, byte_size = ?6, search_text = ?7 WHERE id = ?1",
        |media| {
            vec![
                Box::new(media.kind.code()) as Box<dyn rusqlite::types::ToSql>,
                Box::new(media.mime_type.clone()),
                Box::new(media.file_name.clone()),
                Box::new(media.content_hash.clone()),
                Box::new(i64::try_from(media.byte_size).unwrap_or(i64::MAX)),
                Box::new(normalize(&media_search_text(media))),
            ]
        },
        &mut report.media,
    )?;

    transaction
        .execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('search_index_version', ?1)",
            params![SEARCH_INDEX_VERSION.to_string()],
        )
        .map_err(db_error)?;
    transaction.commit().map_err(db_error)?;
    Ok(report)
}

/// Reads every `(id, payload)` pair of a table and rewrites its derived
/// columns with `columns`, inside the caller's transaction.
fn reindex_table<T: serde::de::DeserializeOwned>(
    transaction: &Transaction<'_>,
    table: &str,
    update_sql: &str,
    columns: impl Fn(&T) -> Vec<Box<dyn rusqlite::types::ToSql>>,
    counter: &mut u64,
) -> Result<()> {
    let rows: Vec<(String, String)> = {
        let mut statement = transaction
            .prepare(&format!("SELECT id, payload FROM {table}"))
            .map_err(db_error)?;
        statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?
    };
    for (id, payload) in rows {
        let entity: T = crate::convert::parse_json(&payload)?;
        let mut parameters: Vec<Box<dyn rusqlite::types::ToSql>> = vec![Box::new(id)];
        parameters.extend(columns(&entity));
        let references: Vec<&dyn rusqlite::types::ToSql> =
            parameters.iter().map(AsRef::as_ref).collect();
        transaction
            .execute(update_sql, references.as_slice())
            .map_err(db_error)?;
        *counter += 1;
    }
    Ok(())
}
