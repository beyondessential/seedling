-- The Postgres databases set aside on their clusters after their apps stopped
-- using them, each kept until an operator restores or drops it. A record
-- outlives the app it was held from.
--
-- `dbname` is the name the database has on the cluster while it is held.
-- `recorded_dbname` is the recorded name a hold renames it from, and a restore
-- renames it to, so that either can be finished after a restart.
--
-- `state` is 'holding', 'held', 'restoring' or 'dropping'. Every state but
-- 'held' is unfinished work on the cluster.
CREATE TABLE IF NOT EXISTS postgres_held_databases (
    id              TEXT NOT NULL PRIMARY KEY,
    app             TEXT NOT NULL,
    database        TEXT NOT NULL,
    cluster         TEXT NOT NULL REFERENCES postgres_clusters(name),
    dbname          TEXT NOT NULL UNIQUE,
    recorded_dbname TEXT NOT NULL,
    -- 'uninstall', 'unmapping', 'remapping' or 'deregistration'.
    cause           TEXT NOT NULL,
    -- The cluster a remapping moved the mapping to.
    remapped_to     TEXT,
    state           TEXT NOT NULL,
    held_at         TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS postgres_held_databases_cluster
    ON postgres_held_databases (cluster);

-- The roles held with a database, the owner role's `role` being ''.
CREATE TABLE IF NOT EXISTS postgres_held_database_roles (
    held_id            TEXT NOT NULL
        REFERENCES postgres_held_databases(id) ON DELETE CASCADE,
    role               TEXT NOT NULL,
    role_name          TEXT NOT NULL UNIQUE,
    recorded_role_name TEXT NOT NULL,
    PRIMARY KEY (held_id, role)
);

-- Whether taking over the database the mapping adopted has yet to finish, so
-- that a takeover something interrupted is gone on with rather than leaving
-- objects in the database owned by whoever placed it.
ALTER TABLE postgres_database_mappings ADD COLUMN adopting INTEGER NOT NULL DEFAULT 0;
