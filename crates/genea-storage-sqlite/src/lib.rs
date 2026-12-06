use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use genea_domain::EntityKind;
use genea_storage_api::{
    ArchivedEntity, AuditRecord, Conversation, ConversationStore, EventFilter, GenealogyRepository,
    Message, MessageRole, Page, PageRequest, PersonFilter, Proposal, ProposalStatus, ProposalStore,
    Result, SearchHit, SearchProvider, SearchRequest, StorageError, StoreSnapshot, StoreStats,
    WriteBatch,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tracing::{debug, info, warn};

mod convert;
mod search;
mod write;

/// Versions are applied in order. Never edit an applied migration in place:
/// add a new file and bump the version.
const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("../migrations/0001_init.sql")),
    (2, include_str!("../migrations/0002_archive.sql")),
    (3, include_str!("../migrations/0003_meta.sql")),
];

/// Version of the derived-column logic (`search_text`, `date_sort`, …).
/// Bump it whenever the normalisation or extraction rules change: stores
/// carrying an older version keep rows written with the old rules until
/// `reindex` rebuilds them.
pub const SEARCH_INDEX_VERSION: u32 = 1;

/// SQLite-backed store implementing the structured repository, conversation,
/// proposal and search contracts.
///
/// A single connection is protected by a mutex and all calls run on a blocking
/// thread. This is appropriate for a local-first single-user application and
/// avoids a second connection pool abstraction. Concurrent reads are served
/// by `SQLite` WAL when multiple processes open the same file.
#[derive(Clone)]
pub struct SqliteStore {
    connection: Arc<Mutex<Connection>>,
    path: Option<PathBuf>,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl SqliteStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(&path).map_err(convert::db_error)?;
        configure(&connection, true)?;
        info!(path = %path.display(), "opened SQLite database");
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
            path: Some(path),
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        let connection = Connection::open_in_memory().map_err(convert::db_error)?;
        configure(&connection, false)?;
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
            path: None,
        })
    }

    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    async fn call<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let connection = Arc::clone(&self.connection);
        tokio::task::spawn_blocking(move || {
            // A panic in an earlier operation poisons the mutex, but not the
            // connection: an interrupted transaction is rolled back when it
            // is dropped during unwinding. Refusing every later call would
            // turn one bug into a permanently unusable store.
            let mut guard = connection
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            operation(&mut guard)
        })
        .await
        .map_err(|error| StorageError::backend(format!("storage task failed: {error}")))?
    }

    /// Rows written before a normalisation fix stay silently unsearchable:
    /// warn once per migrate when the stored index version is missing on a
    /// non-empty base or differs from the current rules.
    async fn warn_on_stale_search_index(&self) -> Result<()> {
        self.call(|connection| {
            let stored: Option<String> = connection
                .query_row(
                    "SELECT value FROM meta WHERE key = 'search_index_version'",
                    [],
                    |row| row.get(0),
                )
                .ok();
            let empty: bool = connection
                .query_row("SELECT NOT EXISTS(SELECT 1 FROM people)", [], |row| {
                    row.get(0)
                })
                .map_err(convert::db_error)?;
            let current = SEARCH_INDEX_VERSION.to_string();
            match stored.as_deref() {
                Some(value) if value == current => {}
                None if empty => {
                    // A fresh base has nothing to rebuild: it is current by
                    // construction, so record the version silently.
                    connection
                        .execute(
                            "INSERT OR REPLACE INTO meta(key, value) VALUES ('search_index_version', ?1)",
                            params![current],
                        )
                        .map_err(convert::db_error)?;
                }
                stored => {
                    warn!(
                        stored_version = stored,
                        current_version = SEARCH_INDEX_VERSION,
                        "search index built with older rules; run `genea reindex`"
                    );
                }
            }
            Ok(())
        })
        .await
    }

    fn apply_migrations(connection: &mut Connection) -> Result<u32> {
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS schema_migrations (
                    version INTEGER PRIMARY KEY,
                    applied_at TEXT NOT NULL
                );",
            )
            .map_err(convert::db_error)?;

        let mut current: u32 = 0;
        for (version, sql) in MIGRATIONS {
            // The decision "is this version applied?" is taken inside the
            // write transaction: two processes migrating at once cannot both
            // read "not applied" and replay the same script.
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(convert::db_error)?;
            let applied: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
                    params![version],
                    |row| row.get(0),
                )
                .map_err(convert::db_error)?;
            if applied {
                current = *version;
                continue;
            }
            transaction.execute_batch(sql).map_err(convert::db_error)?;
            transaction
                .execute(
                    "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, ?2)",
                    params![version, convert::now_text()],
                )
                .map_err(convert::db_error)?;
            transaction
                .pragma_update(None, "user_version", version)
                .map_err(convert::db_error)?;
            transaction.commit().map_err(convert::db_error)?;
            debug!(version, "applied schema migration");
            current = *version;
        }
        Ok(current)
    }
}

fn configure(connection: &Connection, wal: bool) -> Result<()> {
    connection
        .busy_timeout(std::time::Duration::from_secs(5))
        .map_err(convert::db_error)?;
    connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(convert::db_error)?;
    connection
        .pragma_update(None, "synchronous", "NORMAL")
        .map_err(convert::db_error)?;
    if wal {
        let mode: String = connection
            .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            .map_err(convert::db_error)?;
        if !mode.eq_ignore_ascii_case("wal") {
            // Network shares and read-only media refuse WAL; the store still
            // works, but concurrent readers are no longer isolated from writers.
            warn!(
                mode,
                "SQLite refused WAL journaling; continuing in another mode"
            );
        }
        // Keep the `-wal` file from growing without bound.
        connection
            .pragma_update(None, "journal_size_limit", 64 * 1024 * 1024)
            .map_err(convert::db_error)?;
    }
    Ok(())
}

#[async_trait::async_trait]
impl GenealogyRepository for SqliteStore {
    async fn migrate(&self) -> Result<u32> {
        let version = self.call(Self::apply_migrations).await?;
        self.warn_on_stale_search_index().await?;
        Ok(version)
    }

    async fn reindex(&self) -> Result<genea_storage_api::ReindexReport> {
        self.call(write::reindex_all).await
    }

    async fn schema_version(&self) -> Result<u32> {
        self.call(|connection| {
            let exists: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
                    [],
                    |row| row.get(0),
                )
                .map_err(convert::db_error)?;
            if exists == 0 {
                return Ok(0);
            }
            connection
                .query_row(
                    "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                    [],
                    |row| row.get(0),
                )
                .map_err(convert::db_error)
        })
        .await
    }

    async fn commit(&self, batch: WriteBatch) -> Result<usize> {
        let audit = batch.audit;
        let operations = batch.operations;
        // "Audit in the same transaction" is a storage guarantee, not a
        // caller convention: a mutation without any audit entry is refused.
        if !operations.is_empty() && audit.is_empty() {
            return Err(StorageError::invalid(
                "a write batch must carry at least one audit entry",
            ));
        }
        if let Some(entry) = audit
            .iter()
            .find(|entry| entry.actor.trim().is_empty() || entry.action.trim().is_empty())
        {
            return Err(StorageError::invalid(format!(
                "audit entry for {} {} has no actor or action",
                entry.entity_kind.as_str(),
                entry.entity_id
            )));
        }
        self.call(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(convert::db_error)?;
            let mut applied = 0_usize;
            for operation in &operations {
                write::apply(&transaction, operation)?;
                applied += 1;
            }
            for entry in &audit {
                transaction
                    .execute(
                        "INSERT INTO audit_log(at, actor, action, entity_kind, entity_id, details)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            convert::time_text(entry.at),
                            entry.actor,
                            entry.action,
                            entry.entity_kind.as_str(),
                            entry.entity_id,
                            serde_json::to_string(&entry.details)
                                .map_err(|error| StorageError::Serialization(error.to_string()))?,
                        ],
                    )
                    .map_err(convert::db_error)?;
            }
            transaction.commit().map_err(convert::db_error)?;
            Ok(applied)
        })
        .await
    }

    async fn get_person(
        &self,
        id: &genea_domain::PersonId,
    ) -> Result<Option<genea_domain::Person>> {
        let id = id.to_string();
        self.call(move |connection| {
            convert::load_json(
                connection,
                "SELECT payload FROM people WHERE id = ?1",
                &id,
                "person",
            )
        })
        .await
    }

    async fn list_people(
        &self,
        filter: &PersonFilter,
        page: PageRequest,
    ) -> Result<Page<genea_domain::Person>> {
        let filter = filter.clone();
        self.call(move |connection| {
            let text = filter.text.as_deref().map(convert::normalize);
            let text_pattern = text
                .as_ref()
                .map(|value| format!("%{}%", convert::escape_like(value)));
            let sex = filter.sex.as_ref().map(genea_domain::Sex::code);
            let where_clause = "WHERE (?1 IS NULL OR EXISTS (
                    SELECT 1 FROM person_names n
                    WHERE n.person_id = p.id AND n.normalized LIKE ?1 ESCAPE '\\'
                ) OR p.search_text LIKE ?1 ESCAPE '\\')
                AND (?2 IS NULL OR p.sex = ?2)
                AND p.archived_at IS NULL";
            let total: u64 = connection
                .query_row(
                    &format!("SELECT COUNT(*) FROM people p {where_clause}"),
                    params![text_pattern, sex],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(&format!(
                    "SELECT payload FROM people p {where_clause}
                     ORDER BY p.primary_name COLLATE NOCASE, p.id
                     LIMIT ?3 OFFSET ?4"
                ))
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![
                        text_pattern,
                        sex,
                        i64::from(page.limit()),
                        i64::from(page.offset())
                    ],
                    |row| row.get::<_, String>(0),
                )
                .map_err(convert::db_error)?;
            let mut people = Vec::new();
            for row in rows {
                people.push(convert::parse_json::<genea_domain::Person>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(Page::new(people, total, page))
        })
        .await
    }

    async fn count_people(&self) -> Result<u64> {
        self.call(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM people WHERE archived_at IS NULL",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)
        })
        .await
    }

    async fn get_event(&self, id: &genea_domain::EventId) -> Result<Option<genea_domain::Event>> {
        let id = id.to_string();
        self.call(move |connection| {
            convert::load_json(
                connection,
                "SELECT payload FROM events WHERE id = ?1",
                &id,
                "event",
            )
        })
        .await
    }

    async fn list_events(
        &self,
        filter: &EventFilter,
        page: PageRequest,
    ) -> Result<Page<genea_domain::Event>> {
        let filter = filter.clone();
        self.call(move |connection| {
            let person = filter.person_id.map(|id| id.to_string());
            let kind = filter.kind.as_ref().map(genea_domain::EventKind::code);
            let text = filter.text.as_deref().map(convert::normalize);
            let pattern = text
                .as_ref()
                .map(|value| format!("%{}%", convert::escape_like(value)));
            let where_clause = "WHERE (?1 IS NULL OR EXISTS (
                    SELECT 1 FROM event_participants ep
                    WHERE ep.event_id = e.id AND ep.person_id = ?1
                ))
                AND (?2 IS NULL OR e.kind = ?2)
                AND (?3 IS NULL OR e.search_text LIKE ?3 ESCAPE '\\')
                AND e.archived_at IS NULL
                AND NOT EXISTS (
                    SELECT 1 FROM event_participants epa
                    JOIN people pa ON pa.id = epa.person_id
                    WHERE epa.event_id = e.id AND pa.archived_at IS NOT NULL
                )";
            let total: u64 = connection
                .query_row(
                    &format!("SELECT COUNT(*) FROM events e {where_clause}"),
                    params![person, kind, pattern],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(&format!(
                    "SELECT payload FROM events e {where_clause}
                     ORDER BY COALESCE(e.date_sort, '9999-99-99'), e.id
                     LIMIT ?4 OFFSET ?5"
                ))
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![
                        person,
                        kind,
                        pattern,
                        i64::from(page.limit()),
                        i64::from(page.offset())
                    ],
                    |row| row.get::<_, String>(0),
                )
                .map_err(convert::db_error)?;
            let mut events = Vec::new();
            for row in rows {
                events.push(convert::parse_json::<genea_domain::Event>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(Page::new(events, total, page))
        })
        .await
    }

    async fn events_for_person(
        &self,
        person: &genea_domain::PersonId,
        page: PageRequest,
    ) -> Result<Page<genea_domain::Event>> {
        self.list_events(
            &EventFilter {
                person_id: Some(person.clone()),
                kind: None,
                text: None,
            },
            page,
        )
        .await
    }

    async fn get_relationship(
        &self,
        id: &genea_domain::RelationshipId,
    ) -> Result<Option<genea_domain::Relationship>> {
        let id = id.to_string();
        self.call(move |connection| {
            convert::load_json(
                connection,
                "SELECT payload FROM relationships WHERE id = ?1",
                &id,
                "relationship",
            )
        })
        .await
    }

    async fn list_relationships(
        &self,
        page: PageRequest,
    ) -> Result<Page<genea_domain::Relationship>> {
        self.call(move |connection| {
            let total: u64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM relationships r
                     WHERE r.archived_at IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM relationship_participants rpa
                         JOIN people pa ON pa.id = rpa.person_id
                         WHERE rpa.relationship_id = r.id AND pa.archived_at IS NOT NULL
                     )",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(
                    "SELECT r.payload FROM relationships r
                     WHERE r.archived_at IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM relationship_participants rpa
                         JOIN people pa ON pa.id = rpa.person_id
                         WHERE rpa.relationship_id = r.id AND pa.archived_at IS NOT NULL
                     )
                     ORDER BY r.created_at, r.id LIMIT ?1 OFFSET ?2",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![i64::from(page.limit()), i64::from(page.offset())],
                    |row| row.get::<_, String>(0),
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(convert::parse_json::<genea_domain::Relationship>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn relationships_for_person(
        &self,
        person: &genea_domain::PersonId,
        page: PageRequest,
    ) -> Result<Page<genea_domain::Relationship>> {
        let person = person.to_string();
        self.call(move |connection| {
            let total: u64 = connection
                .query_row(
                    "SELECT COUNT(DISTINCT r.id) FROM relationships r
                     JOIN relationship_participants rp ON rp.relationship_id = r.id
                     WHERE rp.person_id = ?1 AND r.archived_at IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM relationship_participants rpa
                         JOIN people pa ON pa.id = rpa.person_id
                         WHERE rpa.relationship_id = r.id AND pa.archived_at IS NOT NULL
                     )",
                    params![person],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(
                    "SELECT r.payload FROM relationships r
                     JOIN relationship_participants rp ON rp.relationship_id = r.id
                     WHERE rp.person_id = ?1 AND r.archived_at IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM relationship_participants rpa
                         JOIN people pa ON pa.id = rpa.person_id
                         WHERE rpa.relationship_id = r.id AND pa.archived_at IS NOT NULL
                     )
                     ORDER BY r.created_at, r.id LIMIT ?2 OFFSET ?3",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![person, i64::from(page.limit()), i64::from(page.offset())],
                    |row| row.get::<_, String>(0),
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(convert::parse_json::<genea_domain::Relationship>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn relationships_for_people(
        &self,
        people: &[genea_domain::PersonId],
    ) -> Result<Vec<genea_domain::Relationship>> {
        let ids: Vec<String> = people.iter().map(ToString::to_string).collect();
        self.call(move |connection| {
            let mut relationships = Vec::new();
            // SQLite accepts at most 999 variables by default; chunking also
            // keeps each statement small enough to stay readable in traces.
            for chunk in ids.chunks(500) {
                if chunk.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; chunk.len()].join(", ");
                let sql = format!(
                    "SELECT DISTINCT r.payload FROM relationships r
                     JOIN relationship_participants rp ON rp.relationship_id = r.id
                     WHERE rp.person_id IN ({placeholders}) AND r.archived_at IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM relationship_participants rpa
                         JOIN people pa ON pa.id = rpa.person_id
                         WHERE rpa.relationship_id = r.id AND pa.archived_at IS NOT NULL
                     )
                     ORDER BY r.created_at, r.id"
                );
                let mut statement = connection.prepare(&sql).map_err(convert::db_error)?;
                let rows = statement
                    .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                        row.get::<_, String>(0)
                    })
                    .map_err(convert::db_error)?;
                for row in rows {
                    relationships.push(convert::parse_json::<genea_domain::Relationship>(
                        &row.map_err(convert::db_error)?,
                    )?);
                }
            }
            Ok(relationships)
        })
        .await
    }

    async fn events_for_people(
        &self,
        people: &[genea_domain::PersonId],
    ) -> Result<Vec<genea_domain::Event>> {
        let ids: Vec<String> = people.iter().map(ToString::to_string).collect();
        self.call(move |connection| {
            let mut events = Vec::new();
            for chunk in ids.chunks(500) {
                if chunk.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; chunk.len()].join(", ");
                let sql = format!(
                    "SELECT DISTINCT e.payload FROM events e
                     JOIN event_participants ep ON ep.event_id = e.id
                     WHERE ep.person_id IN ({placeholders}) AND e.archived_at IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM event_participants epa
                         JOIN people pa ON pa.id = epa.person_id
                         WHERE epa.event_id = e.id AND pa.archived_at IS NOT NULL
                     )
                     ORDER BY COALESCE(e.date_sort, '9999-99-99'), e.id"
                );
                let mut statement = connection.prepare(&sql).map_err(convert::db_error)?;
                let rows = statement
                    .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                        row.get::<_, String>(0)
                    })
                    .map_err(convert::db_error)?;
                for row in rows {
                    events.push(convert::parse_json::<genea_domain::Event>(
                        &row.map_err(convert::db_error)?,
                    )?);
                }
            }
            Ok(events)
        })
        .await
    }

    async fn people_by_ids(
        &self,
        ids: &[genea_domain::PersonId],
    ) -> Result<Vec<genea_domain::Person>> {
        let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
        self.call(move |connection| {
            let mut people = Vec::new();
            for chunk in ids.chunks(500) {
                if chunk.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; chunk.len()].join(", ");
                let sql = format!("SELECT payload FROM people WHERE id IN ({placeholders})");
                let mut statement = connection.prepare(&sql).map_err(convert::db_error)?;
                let rows = statement
                    .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                        row.get::<_, String>(0)
                    })
                    .map_err(convert::db_error)?;
                for row in rows {
                    people.push(convert::parse_json::<genea_domain::Person>(
                        &row.map_err(convert::db_error)?,
                    )?);
                }
            }
            Ok(people)
        })
        .await
    }

    async fn get_source(
        &self,
        id: &genea_domain::SourceId,
    ) -> Result<Option<genea_domain::Source>> {
        let id = id.to_string();
        self.call(move |connection| {
            convert::load_json(
                connection,
                "SELECT payload FROM sources WHERE id = ?1",
                &id,
                "source",
            )
        })
        .await
    }

    async fn list_sources(&self, page: PageRequest) -> Result<Page<genea_domain::Source>> {
        self.call(move |connection| {
            let total: u64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sources WHERE archived_at IS NULL",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(
                    "SELECT payload FROM sources
                     WHERE archived_at IS NULL
                     ORDER BY title COLLATE NOCASE, id LIMIT ?1 OFFSET ?2",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![i64::from(page.limit()), i64::from(page.offset())],
                    |row| row.get::<_, String>(0),
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(convert::parse_json::<genea_domain::Source>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn get_assertion(
        &self,
        id: &genea_domain::AssertionId,
    ) -> Result<Option<genea_domain::Assertion>> {
        let id = id.to_string();
        self.call(move |connection| {
            convert::load_json(
                connection,
                "SELECT payload FROM assertions WHERE id = ?1",
                &id,
                "assertion",
            )
        })
        .await
    }

    async fn list_assertions(&self, page: PageRequest) -> Result<Page<genea_domain::Assertion>> {
        self.call(move |connection| {
            let total: u64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM assertions WHERE archived_at IS NULL",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(
                    "SELECT payload FROM assertions
                     WHERE archived_at IS NULL
                     ORDER BY created_at, id LIMIT ?1 OFFSET ?2",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![i64::from(page.limit()), i64::from(page.offset())],
                    |row| row.get::<_, String>(0),
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(convert::parse_json::<genea_domain::Assertion>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn assertions_for(
        &self,
        subject: &genea_domain::SubjectRef,
    ) -> Result<Vec<genea_domain::Assertion>> {
        let kind = subject.kind().to_owned();
        let id = subject.id().to_owned();
        self.call(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT payload FROM assertions
                     WHERE subject_kind = ?1 AND subject_id = ?2 AND archived_at IS NULL
                     ORDER BY created_at, id",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(params![kind, id], |row| row.get::<_, String>(0))
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(convert::parse_json::<genea_domain::Assertion>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(items)
        })
        .await
    }

    async fn assertions_for_source(
        &self,
        source: &genea_domain::SourceId,
    ) -> Result<Vec<genea_domain::Assertion>> {
        let source = source.to_string();
        self.call(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT a.payload FROM assertions a
                     JOIN assertion_sources s ON s.assertion_id = a.id
                     WHERE s.source_id = ?1 AND a.archived_at IS NULL
                     ORDER BY a.created_at, a.id",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(params![source], |row| row.get::<_, String>(0))
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(convert::parse_json::<genea_domain::Assertion>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(items)
        })
        .await
    }

    async fn get_media(&self, id: &genea_domain::MediaId) -> Result<Option<genea_domain::Media>> {
        let id = id.to_string();
        self.call(move |connection| {
            convert::load_json(
                connection,
                "SELECT payload FROM media WHERE id = ?1",
                &id,
                "media",
            )
        })
        .await
    }

    async fn list_media(&self, page: PageRequest) -> Result<Page<genea_domain::Media>> {
        self.call(move |connection| {
            let total: u64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM media WHERE archived_at IS NULL",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(
                    "SELECT payload FROM media
                     WHERE archived_at IS NULL
                     ORDER BY created_at, id LIMIT ?1 OFFSET ?2",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![i64::from(page.limit()), i64::from(page.offset())],
                    |row| row.get::<_, String>(0),
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(convert::parse_json::<genea_domain::Media>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn media_for_target(
        &self,
        target: &genea_domain::MediaTarget,
    ) -> Result<Vec<genea_domain::Media>> {
        let kind = target.kind().to_owned();
        let id = target.id().to_owned();
        self.call(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT m.payload FROM media m
                     JOIN media_links l ON l.media_id = m.id
                     WHERE l.target_kind = ?1 AND l.target_id = ?2 AND m.archived_at IS NULL
                     ORDER BY m.created_at, m.id",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(params![kind, id], |row| row.get::<_, String>(0))
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(convert::parse_json::<genea_domain::Media>(
                    &row.map_err(convert::db_error)?,
                )?);
            }
            Ok(items)
        })
        .await
    }

    async fn targets_for_media(
        &self,
        media: &genea_domain::MediaId,
    ) -> Result<Vec<genea_domain::MediaTarget>> {
        let media = media.to_string();
        self.call(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT target_kind, target_id FROM media_links
                     WHERE media_id = ?1 ORDER BY target_kind, target_id",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(params![media], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                let (kind, id) = row.map_err(convert::db_error)?;
                items.push(
                    genea_domain::MediaTarget::from_parts(&kind, &id)
                        .map_err(|error| StorageError::invalid(error.to_string()))?,
                );
            }
            Ok(items)
        })
        .await
    }

    async fn list_archived(&self, page: PageRequest) -> Result<Page<ArchivedEntity>> {
        self.call(move |connection| {
            const UNION: &str = "SELECT 'person' AS kind, id, primary_name AS title,
                                        archived_at, archive_reason, revision
                                 FROM people WHERE archived_at IS NOT NULL
                                 UNION ALL
                                 SELECT 'event' AS kind, id,
                                        kind || ' ' || COALESCE(date_sort, '') AS title,
                                        archived_at, archive_reason, revision
                                 FROM events WHERE archived_at IS NOT NULL
                                 UNION ALL
                                 SELECT 'relationship' AS kind, id, kind AS title,
                                        archived_at, archive_reason, revision
                                 FROM relationships WHERE archived_at IS NOT NULL
                                 UNION ALL
                                 SELECT 'source' AS kind, id, title,
                                        archived_at, archive_reason, revision
                                 FROM sources WHERE archived_at IS NOT NULL
                                 UNION ALL
                                 SELECT 'assertion' AS kind, id,
                                        subject_kind || ' ' || subject_id AS title,
                                        archived_at, archive_reason, revision
                                 FROM assertions WHERE archived_at IS NOT NULL
                                 UNION ALL
                                 SELECT 'media' AS kind, id, file_name AS title,
                                        archived_at, archive_reason, revision
                                 FROM media WHERE archived_at IS NOT NULL";
            let total: u64 = connection
                .query_row(
                    &format!("SELECT COUNT(*) FROM ({UNION})"),
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(&format!(
                    "SELECT kind, id, title, archived_at, archive_reason, revision
                     FROM ({UNION})
                     ORDER BY archived_at DESC, kind, id
                     LIMIT ?1 OFFSET ?2"
                ))
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![i64::from(page.limit()), i64::from(page.offset())],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, i64>(5)?,
                        ))
                    },
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                let (kind, id, title, archived_at, archive_reason, revision) =
                    row.map_err(convert::db_error)?;
                let kind = match kind.as_str() {
                    "person" => EntityKind::Person,
                    "event" => EntityKind::Event,
                    "relationship" => EntityKind::Relationship,
                    "source" => EntityKind::Source,
                    "assertion" => EntityKind::Assertion,
                    "media" => EntityKind::Media,
                    other => {
                        return Err(StorageError::invalid(format!(
                            "archive returned unknown kind {other}"
                        )));
                    }
                };
                items.push(ArchivedEntity {
                    kind,
                    id,
                    title,
                    archived_at: convert::parse_time(&archived_at)?,
                    archive_reason,
                    revision: u64::try_from(revision).map_err(|_| {
                        StorageError::invalid(format!("revision {revision} is out of range"))
                    })?,
                });
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn snapshot(&self) -> Result<StoreSnapshot> {
        self.call(|connection| {
            // One read transaction: the six lists describe the same instant
            // even when another process writes in between.
            let transaction = connection.transaction().map_err(convert::db_error)?;
            let connection = &*transaction;
            Ok(StoreSnapshot {
                people: convert::load_all_json(
                    connection,
                    "SELECT payload FROM people ORDER BY primary_name COLLATE NOCASE, id",
                    "person",
                )?,
                events: convert::load_all_json(
                    connection,
                    "SELECT payload FROM events ORDER BY COALESCE(date_sort, '9999-99-99'), id",
                    "event",
                )?,
                relationships: convert::load_all_json(
                    connection,
                    "SELECT payload FROM relationships ORDER BY created_at, id",
                    "relationship",
                )?,
                sources: convert::load_all_json(
                    connection,
                    "SELECT payload FROM sources ORDER BY title COLLATE NOCASE, id",
                    "source",
                )?,
                assertions: convert::load_all_json(
                    connection,
                    "SELECT payload FROM assertions ORDER BY created_at, id",
                    "assertion",
                )?,
                media: convert::load_all_json(
                    connection,
                    "SELECT payload FROM media ORDER BY created_at, id",
                    "media",
                )?,
                media_links: {
                    let mut statement = connection
                        .prepare(
                            "SELECT media_id, target_kind, target_id FROM media_links
                             ORDER BY media_id, target_kind, target_id",
                        )
                        .map_err(convert::db_error)?;
                    let rows = statement
                        .query_map([], |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                            ))
                        })
                        .map_err(convert::db_error)?;
                    let mut links = Vec::new();
                    for row in rows {
                        let (media_id, kind, id) = row.map_err(convert::db_error)?;
                        links.push(genea_storage_api::MediaLink {
                            media_id: genea_domain::MediaId::new(media_id)
                                .map_err(|error| StorageError::invalid(error.to_string()))?,
                            target: genea_domain::MediaTarget::from_parts(&kind, &id)
                                .map_err(|error| StorageError::invalid(error.to_string()))?,
                        });
                    }
                    links
                },
            })
        })
        .await
    }

    async fn recent_audit(&self, limit: u32) -> Result<Vec<AuditRecord>> {
        self.call(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT id, at, actor, action, entity_kind, entity_id, details
                     FROM audit_log ORDER BY id DESC LIMIT ?1",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(params![i64::from(limit.clamp(1, 500))], convert::audit_row)
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row.map_err(convert::db_error)?);
            }
            Ok(items)
        })
        .await
    }

    async fn audit_for(&self, kind: EntityKind, id: &str) -> Result<Vec<AuditRecord>> {
        let id = id.to_owned();
        self.call(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT id, at, actor, action, entity_kind, entity_id, details
                     FROM audit_log WHERE entity_kind = ?1 AND entity_id = ?2
                     ORDER BY id ASC",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(params![kind.as_str(), id], convert::audit_row)
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row.map_err(convert::db_error)?);
            }
            Ok(items)
        })
        .await
    }

    async fn person_created_by(&self, actor: &str) -> Result<Option<genea_domain::PersonId>> {
        let actor = actor.to_owned();
        self.call(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT DISTINCT entity_id FROM audit_log
                     WHERE actor = ?1 AND entity_kind = 'person' AND action = 'person.create'
                     LIMIT 2",
                )
                .map_err(convert::db_error)?;
            let mut rows = statement.query(params![actor]).map_err(convert::db_error)?;
            let Some(row) = rows.next().map_err(convert::db_error)? else {
                return Ok(None);
            };
            let id: String = row.get(0).map_err(convert::db_error)?;
            if rows.next().map_err(convert::db_error)?.is_some() {
                return Ok(None);
            }
            genea_domain::PersonId::new(id)
                .map(Some)
                .map_err(|error| genea_storage_api::StorageError::invalid(error.to_string()))
        })
        .await
    }

    async fn stats(&self) -> Result<StoreStats> {
        self.call(|connection| {
            let mut stats = StoreStats {
                people: 0,
                events: 0,
                relationships: 0,
                sources: 0,
                assertions: 0,
                media: 0,
                schema_version: 0,
            };
            // Contract: an uninitialised store reports schema version 0
            // instead of failing on missing tables.
            let initialised: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master
                                   WHERE type = 'table' AND name = 'schema_migrations')",
                    [],
                    |row| row.get(0),
                )
                .map_err(convert::db_error)?;
            if !initialised {
                return Ok(stats);
            }
            stats.people = connection
                .query_row(
                    "SELECT COUNT(*) FROM people WHERE archived_at IS NULL",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            // Counters describe the active workspace, not merely rows whose own
            // archive flag is clear. Events and relationships involving an
            // archived person are hidden everywhere else and must not be counted.
            stats.events = connection
                .query_row(
                    "SELECT COUNT(*) FROM events e
                     WHERE e.archived_at IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM event_participants ep
                         JOIN people p ON p.id = ep.person_id
                         WHERE ep.event_id = e.id AND p.archived_at IS NOT NULL
                     )",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            stats.relationships = connection
                .query_row(
                    "SELECT COUNT(*) FROM relationships r
                     WHERE r.archived_at IS NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM relationship_participants rp
                         JOIN people p ON p.id = rp.person_id
                         WHERE rp.relationship_id = r.id AND p.archived_at IS NOT NULL
                     )",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            for (field, table) in [
                (&mut stats.sources, "sources"),
                (&mut stats.assertions, "assertions"),
                (&mut stats.media, "media"),
            ] {
                *field = connection
                    .query_row(
                        &format!("SELECT COUNT(*) FROM {table} WHERE archived_at IS NULL"),
                        [],
                        crate::convert::count_row,
                    )
                    .map_err(convert::db_error)?;
            }
            stats.schema_version = connection
                .query_row(
                    "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                    [],
                    |row| row.get(0),
                )
                .map_err(convert::db_error)?;
            Ok(stats)
        })
        .await
    }

    async fn health_check(&self) -> Result<()> {
        self.call(|connection| {
            connection
                .query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
                .map_err(convert::db_error)?;
            let violations: i64 = connection
                .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                    row.get(0)
                })
                .map_err(convert::db_error)?;
            if violations > 0 {
                return Err(StorageError::backend(format!(
                    "database contains {violations} foreign key violations"
                )));
            }
            Ok(())
        })
        .await
    }

    async fn backup_to(&self, destination: &Path) -> Result<()> {
        let destination = destination.to_path_buf();
        self.call(move |connection| {
            if destination.exists() {
                return Err(StorageError::conflict(format!(
                    "backup destination already exists: {}",
                    destination.display()
                )));
            }
            // A lossy conversion would make SQLite write to another file than
            // the one checked above.
            let path = destination
                .to_str()
                .ok_or_else(|| {
                    StorageError::invalid(format!(
                        "backup destination is not valid UTF-8: {}",
                        destination.display()
                    ))
                })?
                .to_owned();
            connection
                .execute("VACUUM INTO ?1", params![path])
                .map_err(convert::db_error)?;
            info!(path = %destination.display(), "SQLite backup created");
            Ok(())
        })
        .await
    }
}

#[async_trait::async_trait]
impl ConversationStore for SqliteStore {
    async fn create_conversation(&self, conversation: &Conversation) -> Result<()> {
        let conversation = conversation.clone();
        self.call(move |connection| {
            connection
                .execute(
                    "INSERT INTO conversations(id, title, created_at, updated_at, metadata)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        conversation.id,
                        conversation.title,
                        convert::time_text(conversation.created_at),
                        convert::time_text(conversation.updated_at),
                        serde_json::to_string(&conversation.metadata)
                            .map_err(|error| StorageError::Serialization(error.to_string()))?,
                    ],
                )
                .map_err(convert::db_error)?;
            Ok(())
        })
        .await
    }

    async fn get_conversation(&self, id: &str) -> Result<Option<Conversation>> {
        let id = id.to_owned();
        self.call(move |connection| {
            connection
                .query_row(
                    "SELECT id, title, created_at, updated_at, metadata
                     FROM conversations WHERE id = ?1",
                    params![id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(convert::db_error)?
                .map(|(id, title, created_at, updated_at, metadata)| {
                    Ok(Conversation {
                        id,
                        title,
                        created_at: convert::parse_time(&created_at)?,
                        updated_at: convert::parse_time(&updated_at)?,
                        metadata: serde_json::from_str(&metadata)
                            .map_err(|error| StorageError::Serialization(error.to_string()))?,
                    })
                })
                .transpose()
        })
        .await
    }

    async fn list_conversations(&self, page: PageRequest) -> Result<Page<Conversation>> {
        self.call(move |connection| {
            let total: u64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM conversations",
                    [],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(
                    "SELECT id, title, created_at, updated_at, metadata
                     FROM conversations ORDER BY updated_at DESC, id
                     LIMIT ?1 OFFSET ?2",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![i64::from(page.limit()), i64::from(page.offset())],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                        ))
                    },
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                let (id, title, created_at, updated_at, metadata) =
                    row.map_err(convert::db_error)?;
                items.push(Conversation {
                    id,
                    title,
                    created_at: convert::parse_time(&created_at)?,
                    updated_at: convert::parse_time(&updated_at)?,
                    metadata: serde_json::from_str(&metadata)
                        .map_err(|error| StorageError::Serialization(error.to_string()))?,
                });
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn rename_conversation(
        &self,
        id: &str,
        title: &str,
        updated_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<()> {
        let id = id.to_owned();
        let title = title.to_owned();
        self.call(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE conversations SET title = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, title, convert::time_text(updated_at)],
                )
                .map_err(convert::db_error)?;
            if changed == 0 {
                return Err(StorageError::not_found("conversation", id));
            }
            Ok(())
        })
        .await
    }

    async fn delete_conversation(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.call(move |connection| {
            let changed = connection
                .execute("DELETE FROM conversations WHERE id = ?1", params![id])
                .map_err(convert::db_error)?;
            if changed == 0 {
                return Err(StorageError::not_found("conversation", id));
            }
            Ok(())
        })
        .await
    }

    async fn append_message(&self, message: &Message) -> Result<()> {
        let message = message.clone();
        self.call(move |connection| {
            // Message and conversation timestamp are one atomic write.
            let connection = connection.transaction().map_err(convert::db_error)?;
            let known: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversations WHERE id = ?1)",
                    params![message.conversation_id],
                    |row| row.get(0),
                )
                .map_err(convert::db_error)?;
            if !known {
                return Err(StorageError::not_found(
                    "conversation",
                    message.conversation_id,
                ));
            }
            connection
                .execute(
                    "INSERT INTO messages(id, conversation_id, role, content, tool_calls,
                                          tool_call_id, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        message.id,
                        message.conversation_id,
                        match message.role {
                            MessageRole::System => "system",
                            MessageRole::User => "user",
                            MessageRole::Assistant => "assistant",
                            MessageRole::Tool => "tool",
                        },
                        message.content,
                        serde_json::to_string(&message.tool_calls)
                            .map_err(|error| StorageError::Serialization(error.to_string()))?,
                        message.tool_call_id,
                        convert::time_text(message.created_at),
                    ],
                )
                .map_err(convert::db_error)?;
            connection
                .execute(
                    "UPDATE conversations SET updated_at = ?2 WHERE id = ?1",
                    params![
                        message.conversation_id,
                        convert::time_text(message.created_at)
                    ],
                )
                .map_err(convert::db_error)?;
            connection.commit().map_err(convert::db_error)?;
            Ok(())
        })
        .await
    }

    async fn list_messages(
        &self,
        conversation_id: &str,
        page: PageRequest,
    ) -> Result<Page<Message>> {
        let conversation_id = conversation_id.to_owned();
        self.call(move |connection| {
            let total: u64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM messages WHERE conversation_id = ?1",
                    params![conversation_id],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(
                    "SELECT id, conversation_id, role, content, tool_calls, tool_call_id, created_at
                     FROM messages WHERE conversation_id = ?1
                     ORDER BY seq ASC LIMIT ?2 OFFSET ?3",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![
                        conversation_id,
                        i64::from(page.limit()),
                        i64::from(page.offset())
                    ],
                    convert::message_row,
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row.map_err(convert::db_error)?);
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn all_messages(&self, conversation_id: &str) -> Result<Vec<Message>> {
        let conversation_id = conversation_id.to_owned();
        self.call(move |connection| {
            let mut statement = connection
                .prepare(
                    "SELECT id, conversation_id, role, content, tool_calls, tool_call_id, created_at
                     FROM messages WHERE conversation_id = ?1 ORDER BY seq ASC",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(params![conversation_id], convert::message_row)
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row.map_err(convert::db_error)?);
            }
            Ok(items)
        })
        .await
    }
}

#[async_trait::async_trait]
impl ProposalStore for SqliteStore {
    async fn save_proposal(&self, proposal: &Proposal) -> Result<()> {
        let proposal = proposal.clone();
        self.call(move |connection| {
            connection
                .execute(
                    "INSERT INTO proposals(id, conversation_id, title, rationale, payload,
                                           status, actor, created_at, decided_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        proposal.id,
                        proposal.conversation_id,
                        proposal.title,
                        proposal.rationale,
                        serde_json::to_string(&proposal.payload)
                            .map_err(|error| StorageError::Serialization(error.to_string()))?,
                        proposal.status.as_str(),
                        proposal.actor,
                        convert::time_text(proposal.created_at),
                        proposal.decided_at.map(convert::time_text),
                    ],
                )
                .map_err(convert::db_error)?;
            Ok(())
        })
        .await
    }

    async fn get_proposal(&self, id: &str) -> Result<Option<Proposal>> {
        let id = id.to_owned();
        self.call(move |connection| {
            connection
                .query_row(
                    "SELECT id, conversation_id, title, rationale, payload, status, actor,
                            created_at, decided_at
                     FROM proposals WHERE id = ?1",
                    params![id],
                    convert::proposal_row,
                )
                .optional()
                .map_err(convert::db_error)
        })
        .await
    }

    async fn list_proposals(
        &self,
        status: Option<ProposalStatus>,
        page: PageRequest,
    ) -> Result<Page<Proposal>> {
        let status = status.map(|value| value.as_str().to_owned());
        self.call(move |connection| {
            let total: u64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM proposals WHERE (?1 IS NULL OR status = ?1)",
                    params![status],
                    crate::convert::count_row,
                )
                .map_err(convert::db_error)?;
            let mut statement = connection
                .prepare(
                    "SELECT id, conversation_id, title, rationale, payload, status, actor,
                            created_at, decided_at
                     FROM proposals WHERE (?1 IS NULL OR status = ?1)
                     ORDER BY created_at DESC, id LIMIT ?2 OFFSET ?3",
                )
                .map_err(convert::db_error)?;
            let rows = statement
                .query_map(
                    params![status, i64::from(page.limit()), i64::from(page.offset())],
                    convert::proposal_row,
                )
                .map_err(convert::db_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row.map_err(convert::db_error)?);
            }
            Ok(Page::new(items, total, page))
        })
        .await
    }

    async fn set_proposal_status(
        &self,
        id: &str,
        expected: ProposalStatus,
        status: ProposalStatus,
        decided_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<()> {
        let id = id.to_owned();
        self.call(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE proposals SET status = ?2, decided_at = ?3
                     WHERE id = ?1 AND status = ?4",
                    params![
                        id,
                        status.as_str(),
                        convert::time_text(decided_at),
                        expected.as_str()
                    ],
                )
                .map_err(convert::db_error)?;
            if changed == 0 {
                let exists: bool = connection
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM proposals WHERE id = ?1)",
                        params![id],
                        |row| row.get(0),
                    )
                    .map_err(convert::db_error)?;
                return Err(if exists {
                    StorageError::conflict(format!(
                        "proposal {id} is no longer {}",
                        expected.as_str()
                    ))
                } else {
                    StorageError::not_found("proposal", id)
                });
            }
            Ok(())
        })
        .await
    }
}

#[async_trait::async_trait]
impl SearchProvider for SqliteStore {
    async fn search(&self, request: &SearchRequest) -> Result<Page<SearchHit>> {
        let request = request.clone();
        self.call(move |connection| search::run(connection, &request))
            .await
    }
}
