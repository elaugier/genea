-- Key-value store for bookkeeping that is not part of the genealogical
-- model, starting with the search-index version (ST-13).
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
