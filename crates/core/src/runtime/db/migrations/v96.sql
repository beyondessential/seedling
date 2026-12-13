-- The published Postgres image catalog as last fetched. A successful fetch
-- replaces every row at once; a failed one writes nothing. `name` is '' for a
-- base image, so the key is never NULL. `library_dirs` is a JSON array of
-- paths within the image, `env` a JSON object of variable names to values.
CREATE TABLE IF NOT EXISTS postgres_catalog_fetched (
    kind         TEXT NOT NULL,
    major        INTEGER NOT NULL,
    name         TEXT NOT NULL,
    image        TEXT NOT NULL,
    library_dirs TEXT NOT NULL,
    env          TEXT NOT NULL,
    PRIMARY KEY (kind, major, name)
);

-- The entries an operator added to the host catalog, each laid over the
-- fetched entry of the same key, if any.
CREATE TABLE IF NOT EXISTS postgres_catalog_operator (
    kind         TEXT NOT NULL,
    major        INTEGER NOT NULL,
    name         TEXT NOT NULL,
    image        TEXT NOT NULL,
    library_dirs TEXT NOT NULL,
    env          TEXT NOT NULL,
    PRIMARY KEY (kind, major, name)
);

-- When the published catalog was last fetched; no row before the first
-- successful fetch.
CREATE TABLE IF NOT EXISTS postgres_catalog_state (
    id         INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    fetched_at TEXT NOT NULL
);

-- The PostgreSQL version a cluster's base image runs, as its probe read it.
-- NULL for a cluster recorded before the version was.
ALTER TABLE postgres_clusters ADD COLUMN version TEXT;

-- A configuration snapshot carries the operator's catalog entries.
CREATE TRIGGER backup_config_postgres_catalog_operator_insert AFTER INSERT ON postgres_catalog_operator
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_postgres_catalog_operator_update AFTER UPDATE ON postgres_catalog_operator
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_postgres_catalog_operator_delete AFTER DELETE ON postgres_catalog_operator
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;
