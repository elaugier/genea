use genea_domain::EntityKind;
use genea_storage_api::{Page, Result, SearchHit, SearchRequest, StorageError};
use rusqlite::{Connection, params};

use crate::convert::{escape_like, normalize};

/// SQL UNION search over the indexed search text. Providers can replace this
/// with FTS5 or embeddings without changing the `SearchProvider` contract.
pub fn run(connection: &Connection, request: &SearchRequest) -> Result<Page<SearchHit>> {
    let query = normalize(request.query.trim());
    if query.is_empty() {
        return Ok(Page::empty(request.page));
    }
    let pattern = format!("%{}%", escape_like(&query));
    let requested = if request.kinds.is_empty() {
        vec![
            EntityKind::Person,
            EntityKind::Event,
            EntityKind::Relationship,
            EntityKind::Source,
            EntityKind::Assertion,
            EntityKind::Media,
        ]
    } else {
        request.kinds.clone()
    };

    let mut branches = Vec::new();
    for kind in requested {
        match kind {
            EntityKind::Person => branches.push(
                "SELECT 'person' AS kind, id, primary_name AS title,
                        COALESCE(sex, '') AS snippet, 1 AS rank
                 FROM people WHERE archived_at IS NULL AND search_text LIKE ?1 ESCAPE '\\'",
            ),
            EntityKind::Event => branches.push(
                "SELECT 'event' AS kind, id, kind || ' ' || COALESCE(date_sort, '') AS title,
                        COALESCE(place_text, '') AS snippet, 2 AS rank
                 FROM events e WHERE e.archived_at IS NULL AND search_text LIKE ?1 ESCAPE '\\'
                   AND NOT EXISTS (
                       SELECT 1 FROM event_participants ep
                       JOIN people p ON p.id = ep.person_id
                       WHERE ep.event_id = e.id AND p.archived_at IS NOT NULL
                   )",
            ),
            EntityKind::Relationship => branches.push(
                "SELECT 'relationship' AS kind, id, kind AS title, '' AS snippet, 3 AS rank
                 FROM relationships r WHERE r.archived_at IS NULL AND search_text LIKE ?1 ESCAPE '\\'
                   AND NOT EXISTS (
                       SELECT 1 FROM relationship_participants rp
                       JOIN people p ON p.id = rp.person_id
                       WHERE rp.relationship_id = r.id AND p.archived_at IS NOT NULL
                   )",
            ),
            EntityKind::Source => branches.push(
                "SELECT 'source' AS kind, id, title, kind AS snippet, 4 AS rank
                 FROM sources WHERE archived_at IS NULL AND search_text LIKE ?1 ESCAPE '\\'",
            ),
            EntityKind::Assertion => branches.push(
                "SELECT 'assertion' AS kind, id, subject_kind || ' ' || subject_id AS title,
                        status AS snippet, 5 AS rank
                 FROM assertions WHERE archived_at IS NULL AND search_text LIKE ?1 ESCAPE '\\'",
            ),
            EntityKind::Media => branches.push(
                "SELECT 'media' AS kind, id, file_name AS title, mime_type AS snippet, 6 AS rank
                 FROM media WHERE archived_at IS NULL AND search_text LIKE ?1 ESCAPE '\\'",
            ),
            EntityKind::Conversation | EntityKind::Proposal | EntityKind::Extension => {}
        }
    }
    if branches.is_empty() {
        return Ok(Page::empty(request.page));
    }

    let union = branches.join(" UNION ALL ");
    let total: u64 = connection
        .query_row(
            &format!("SELECT COUNT(*) FROM ({union})"),
            params![pattern],
            crate::convert::count_row,
        )
        .map_err(crate::convert::db_error)?;

    let mut statement = connection
        .prepare(&format!(
            "SELECT kind, id, title, snippet FROM ({union})
             ORDER BY rank, title COLLATE NOCASE, id
             LIMIT ?2 OFFSET ?3"
        ))
        .map_err(crate::convert::db_error)?;
    let rows = statement
        .query_map(
            params![
                pattern,
                i64::from(request.page.limit()),
                i64::from(request.page.offset())
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .map_err(crate::convert::db_error)?;

    let mut items = Vec::new();
    for row in rows {
        let (kind, id, title, snippet) = row.map_err(crate::convert::db_error)?;
        items.push(SearchHit {
            kind: parse_kind(&kind)?,
            id,
            title,
            snippet,
        });
    }
    Ok(Page::new(items, total, request.page))
}

fn parse_kind(value: &str) -> Result<EntityKind> {
    Ok(match value {
        "person" => EntityKind::Person,
        "event" => EntityKind::Event,
        "relationship" => EntityKind::Relationship,
        "source" => EntityKind::Source,
        "assertion" => EntityKind::Assertion,
        "media" => EntityKind::Media,
        other => {
            return Err(StorageError::invalid(format!(
                "search returned unknown kind {other}"
            )));
        }
    })
}
