-- Logical archive/trash support. Rows are never removed by ordinary deletion:
-- application services timestamp them and normal read paths filter them out.
-- Keeping foreign keys intact makes restoration possible without reconstructing
-- dependency graphs.

ALTER TABLE people ADD COLUMN archived_at TEXT;
ALTER TABLE people ADD COLUMN archive_reason TEXT;
ALTER TABLE events ADD COLUMN archived_at TEXT;
ALTER TABLE events ADD COLUMN archive_reason TEXT;
ALTER TABLE relationships ADD COLUMN archived_at TEXT;
ALTER TABLE relationships ADD COLUMN archive_reason TEXT;
ALTER TABLE sources ADD COLUMN archived_at TEXT;
ALTER TABLE sources ADD COLUMN archive_reason TEXT;
ALTER TABLE assertions ADD COLUMN archived_at TEXT;
ALTER TABLE assertions ADD COLUMN archive_reason TEXT;
ALTER TABLE media ADD COLUMN archived_at TEXT;
ALTER TABLE media ADD COLUMN archive_reason TEXT;

-- Older databases have no archived entities. These updates are defensive: they
-- preserve archive state if a payload was produced by a newer application and
-- copied into an older schema before migration.
UPDATE people SET
    archived_at = json_extract(payload, '$.archived_at'),
    archive_reason = json_extract(payload, '$.archive_reason')
WHERE archived_at IS NULL;
UPDATE events SET
    archived_at = json_extract(payload, '$.archived_at'),
    archive_reason = json_extract(payload, '$.archive_reason')
WHERE archived_at IS NULL;
UPDATE relationships SET
    archived_at = json_extract(payload, '$.archived_at'),
    archive_reason = json_extract(payload, '$.archive_reason')
WHERE archived_at IS NULL;
UPDATE sources SET
    archived_at = json_extract(payload, '$.archived_at'),
    archive_reason = json_extract(payload, '$.archive_reason')
WHERE archived_at IS NULL;
UPDATE assertions SET
    archived_at = json_extract(payload, '$.archived_at'),
    archive_reason = json_extract(payload, '$.archive_reason')
WHERE archived_at IS NULL;
UPDATE media SET
    archived_at = json_extract(payload, '$.archived_at'),
    archive_reason = json_extract(payload, '$.archive_reason')
WHERE archived_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_people_archived ON people(archived_at);
CREATE INDEX IF NOT EXISTS idx_events_archived ON events(archived_at);
CREATE INDEX IF NOT EXISTS idx_relationships_archived ON relationships(archived_at);
CREATE INDEX IF NOT EXISTS idx_sources_archived ON sources(archived_at);
CREATE INDEX IF NOT EXISTS idx_assertions_archived ON assertions(archived_at);
CREATE INDEX IF NOT EXISTS idx_media_archived ON media(archived_at);
