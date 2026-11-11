-- genea schema v1
-- Structured genealogical data is stored in relational columns for identity,
-- provenance and joins; the full validated entity is stored as JSON payload so
-- no domain field is lost. This hybrid is documented in docs/architecture.md.

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS people (
    id              TEXT PRIMARY KEY,
    primary_name    TEXT NOT NULL,
    search_text     TEXT NOT NULL,
    sex             TEXT,
    payload         TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    revision        INTEGER NOT NULL CHECK (revision >= 1)
);

CREATE TABLE IF NOT EXISTS person_names (
    person_id       TEXT NOT NULL REFERENCES people(id) ON DELETE CASCADE,
    position        INTEGER NOT NULL,
    value           TEXT NOT NULL,
    normalized      TEXT NOT NULL,
    kind            TEXT NOT NULL,
    is_primary      INTEGER NOT NULL CHECK (is_primary IN (0, 1)),
    PRIMARY KEY (person_id, position)
);

CREATE INDEX IF NOT EXISTS idx_person_names_normalized
    ON person_names(normalized);
CREATE INDEX IF NOT EXISTS idx_people_primary_name
    ON people(primary_name COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_people_search
    ON people(search_text);

CREATE TABLE IF NOT EXISTS events (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,
    date_sort       TEXT,
    place_text      TEXT,
    search_text     TEXT NOT NULL,
    payload         TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    revision        INTEGER NOT NULL CHECK (revision >= 1)
);

CREATE INDEX IF NOT EXISTS idx_events_date ON events(date_sort);

CREATE TABLE IF NOT EXISTS event_participants (
    event_id        TEXT NOT NULL REFERENCES events(id) ON DELETE CASCADE,
    person_id       TEXT NOT NULL REFERENCES people(id) ON DELETE RESTRICT,
    role            TEXT NOT NULL,
    PRIMARY KEY (event_id, person_id)
);

CREATE INDEX IF NOT EXISTS idx_event_participants_person
    ON event_participants(person_id);

CREATE TABLE IF NOT EXISTS relationships (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,
    search_text     TEXT NOT NULL,
    payload         TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    revision        INTEGER NOT NULL CHECK (revision >= 1)
);

CREATE TABLE IF NOT EXISTS relationship_participants (
    relationship_id TEXT NOT NULL REFERENCES relationships(id) ON DELETE CASCADE,
    person_id       TEXT NOT NULL REFERENCES people(id) ON DELETE RESTRICT,
    role            TEXT NOT NULL,
    PRIMARY KEY (relationship_id, person_id)
);

CREATE INDEX IF NOT EXISTS idx_relationship_participants_person
    ON relationship_participants(person_id);

CREATE TABLE IF NOT EXISTS sources (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,
    title           TEXT NOT NULL,
    search_text     TEXT NOT NULL,
    payload         TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    revision        INTEGER NOT NULL CHECK (revision >= 1)
);

CREATE INDEX IF NOT EXISTS idx_sources_title
    ON sources(title COLLATE NOCASE);

CREATE TABLE IF NOT EXISTS assertions (
    id              TEXT PRIMARY KEY,
    subject_kind    TEXT NOT NULL,
    subject_id      TEXT NOT NULL,
    status          TEXT NOT NULL,
    search_text     TEXT NOT NULL,
    payload         TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    revision        INTEGER NOT NULL CHECK (revision >= 1)
);

CREATE INDEX IF NOT EXISTS idx_assertions_subject
    ON assertions(subject_kind, subject_id);

CREATE TABLE IF NOT EXISTS assertion_sources (
    assertion_id    TEXT NOT NULL REFERENCES assertions(id) ON DELETE CASCADE,
    source_id       TEXT NOT NULL REFERENCES sources(id) ON DELETE RESTRICT,
    PRIMARY KEY (assertion_id, source_id)
);

CREATE INDEX IF NOT EXISTS idx_assertion_sources_source
    ON assertion_sources(source_id);

CREATE TABLE IF NOT EXISTS media (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,
    mime_type       TEXT NOT NULL,
    file_name       TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    byte_size       INTEGER NOT NULL,
    search_text     TEXT NOT NULL,
    payload         TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    revision        INTEGER NOT NULL CHECK (revision >= 1)
);

CREATE INDEX IF NOT EXISTS idx_media_hash ON media(content_hash);

CREATE TABLE IF NOT EXISTS media_links (
    media_id        TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    target_kind     TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    PRIMARY KEY (media_id, target_kind, target_id)
);

CREATE INDEX IF NOT EXISTS idx_media_links_target
    ON media_links(target_kind, target_id);

CREATE TABLE IF NOT EXISTS audit_log (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    at              TEXT NOT NULL,
    actor           TEXT NOT NULL,
    action          TEXT NOT NULL,
    entity_kind     TEXT NOT NULL,
    entity_id       TEXT NOT NULL,
    details         TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_audit_entity
    ON audit_log(entity_kind, entity_id);
CREATE INDEX IF NOT EXISTS idx_audit_at ON audit_log(at);

CREATE TABLE IF NOT EXISTS conversations (
    id              TEXT PRIMARY KEY,
    title           TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    metadata        TEXT NOT NULL DEFAULT '{}'
);

CREATE INDEX IF NOT EXISTS idx_conversations_updated
    ON conversations(updated_at);

CREATE TABLE IF NOT EXISTS messages (
    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
    id              TEXT NOT NULL UNIQUE,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    role            TEXT NOT NULL,
    content         TEXT NOT NULL,
    tool_calls      TEXT NOT NULL DEFAULT 'null',
    tool_call_id    TEXT,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_messages_conversation
    ON messages(conversation_id, seq);

CREATE TABLE IF NOT EXISTS proposals (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT,
    title           TEXT NOT NULL,
    rationale       TEXT NOT NULL,
    payload         TEXT NOT NULL,
    status          TEXT NOT NULL,
    actor           TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    decided_at      TEXT
);

CREATE INDEX IF NOT EXISTS idx_proposals_status
    ON proposals(status, created_at);
