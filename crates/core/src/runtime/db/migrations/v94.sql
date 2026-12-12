-- The Postgres clusters an operator has created. A cluster's workloads run as
-- a registered app under its key, `_postgres/<name>`; this row is what records
-- that the app is a cluster rather than an operator's app. Its app priority is
-- kept in `app_priorities` under the key, as an app's is.
CREATE TABLE IF NOT EXISTS postgres_clusters (
    name          TEXT NOT NULL PRIMARY KEY,
    major         INTEGER NOT NULL,
    base_image    TEXT NOT NULL,
    -- The user and group the base image runs PostgreSQL as, which own the
    -- cluster's data and socket directories.
    uid           INTEGER NOT NULL,
    gid           INTEGER NOT NULL,
    budget_weight REAL NOT NULL,
    created_at    TEXT NOT NULL
);

-- A configuration snapshot reads which registered apps are clusters'.
CREATE TRIGGER backup_config_postgres_clusters_insert AFTER INSERT ON postgres_clusters
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_postgres_clusters_delete AFTER DELETE ON postgres_clusters
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;
