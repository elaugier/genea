use chrono::{DateTime, SecondsFormat, Utc};
use genea_domain::EntityKind;
use genea_storage_api::{
    AuditRecord, Message, MessageRole, Proposal, ProposalStatus, Result, StorageError,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::de::DeserializeOwned;

pub fn now_text() -> String {
    time_text(Utc::now())
}

/// Reads a `COUNT(*)` result. rusqlite does not implement `FromSql` for u64.
pub fn count_row(row: &Row<'_>) -> rusqlite::Result<u64> {
    let value: i64 = row.get(0)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, value))
}

pub fn time_text(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn parse_time(value: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|error| StorageError::invalid(format!("invalid stored timestamp: {error}")))
}

pub fn parse_json<T: DeserializeOwned>(value: &str) -> Result<T> {
    serde_json::from_str(value)
        .map_err(|error| StorageError::Serialization(format!("invalid entity payload: {error}")))
}

/// Lowercase and fold common Latin accents so that `eloise` finds `Éloïse`.
/// This is intentionally a small, dependency-free normalisation, not a full
/// Unicode collation implementation.
#[must_use]
pub fn normalize(value: &str) -> String {
    value
        .chars()
        .flat_map(|ch| match ch {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => {
                vec!['a']
            }
            'æ' | 'Æ' => vec!['a', 'e'],
            'ç' | 'Ç' => vec!['c'],
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => vec!['e'],
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => vec!['i'],
            'ñ' | 'Ñ' => vec!['n'],
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => {
                vec!['o']
            }
            'œ' | 'Œ' => vec!['o', 'e'],
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => vec!['u'],
            'ý' | 'ÿ' | 'Ý' => vec!['y'],
            'ß' | 'ẞ' => vec!['s', 's'],
            // Lowercasing may yield several characters (`İ`): keep the base
            // letters and drop combining marks, as for the accents above.
            other => other
                .to_lowercase()
                .filter(|lowered| !('\u{0300}'..='\u{036f}').contains(lowered))
                .collect(),
        })
        .collect()
}

pub fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub fn db_error(error: rusqlite::Error) -> StorageError {
    use rusqlite::ErrorCode;
    match error {
        rusqlite::Error::SqliteFailure(failure, message) => {
            let text = message.unwrap_or_else(|| failure.to_string());
            match failure.code {
                ErrorCode::ConstraintViolation => {
                    StorageError::conflict(format!("constraint violation: {text}"))
                }
                _ => StorageError::backend(format!("SQLite error: {text}")),
            }
        }
        other => StorageError::backend(format!("SQLite error: {other}")),
    }
}

pub fn load_all_json<T: DeserializeOwned>(
    connection: &Connection,
    sql: &str,
    kind: &'static str,
) -> Result<Vec<T>> {
    let mut statement = connection.prepare(sql).map_err(db_error)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_error)?;
    let mut items = Vec::new();
    for row in rows {
        let payload = row.map_err(db_error)?;
        items.push(parse_json(&payload).map_err(|error| {
            StorageError::Serialization(format!("invalid {kind} payload: {error}"))
        })?);
    }
    Ok(items)
}

pub fn load_json<T: DeserializeOwned>(
    connection: &Connection,
    sql: &str,
    id: &str,
    kind: &'static str,
) -> Result<Option<T>> {
    let payload = connection
        .query_row(sql, params![id], |row| row.get::<_, String>(0))
        .optional()
        .map_err(db_error)?;
    if let Some(payload) = payload {
        Ok(Some(parse_json(&payload)?))
    } else {
        let _ = kind;
        Ok(None)
    }
}

pub fn audit_row(row: &Row<'_>) -> rusqlite::Result<AuditRecord> {
    let at: String = row.get(1)?;
    let kind: String = row.get(4)?;
    let details: String = row.get(6)?;
    Ok(AuditRecord {
        id: row.get(0)?,
        at: parse_time(&at).map_err(to_sql_error)?,
        actor: row.get(2)?,
        action: row.get(3)?,
        entity_kind: parse_entity_kind(&kind).map_err(to_sql_error)?,
        entity_id: row.get(5)?,
        details: serde_json::from_str(&details).map_err(to_sql_error)?,
    })
}

fn to_sql_error(error: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            error.to_string(),
        )),
    )
}

pub fn parse_entity_kind(value: &str) -> Result<EntityKind> {
    Ok(match value {
        "person" => EntityKind::Person,
        "event" => EntityKind::Event,
        "relationship" => EntityKind::Relationship,
        "source" => EntityKind::Source,
        "assertion" => EntityKind::Assertion,
        "media" => EntityKind::Media,
        "conversation" => EntityKind::Conversation,
        "proposal" => EntityKind::Proposal,
        "extension" => EntityKind::Extension,
        other => {
            return Err(StorageError::invalid(format!(
                "unknown entity kind {other}"
            )));
        }
    })
}

pub fn message_row(row: &Row<'_>) -> rusqlite::Result<Message> {
    let role: String = row.get(2)?;
    let created_at: String = row.get(6)?;
    Ok(Message {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        role: match role.as_str() {
            "system" => MessageRole::System,
            "user" => MessageRole::User,
            "assistant" => MessageRole::Assistant,
            "tool" => MessageRole::Tool,
            other => {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("unknown message role {other}"),
                    )),
                ));
            }
        },
        content: row.get(3)?,
        tool_calls: serde_json::from_str(&row.get::<_, String>(4)?).map_err(to_sql_error)?,
        tool_call_id: row.get(5)?,
        created_at: parse_time(&created_at).map_err(to_sql_error)?,
    })
}

pub fn proposal_row(row: &Row<'_>) -> rusqlite::Result<Proposal> {
    let status: String = row.get(5)?;
    let created_at: String = row.get(7)?;
    let decided_at: Option<String> = row.get(8)?;
    let payload: String = row.get(4)?;
    Ok(Proposal {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        title: row.get(2)?,
        rationale: row.get(3)?,
        payload: serde_json::from_str(&payload).map_err(to_sql_error)?,
        status: ProposalStatus::from_code(&status).map_err(to_sql_error)?,
        actor: row.get(6)?,
        created_at: parse_time(&created_at).map_err(to_sql_error)?,
        decided_at: decided_at
            .map(|value| parse_time(&value))
            .transpose()
            .map_err(to_sql_error)?,
    })
}
