-- What an app's definition declares of each Postgres database, taken from the
-- latest successful evaluation and recorded by the commit that adopted it.
--
-- A database the definition stops declaring keeps its row with `declared` 0,
-- so that what was last recorded for it can still be listed and a mapping that
-- names it is kept. A failed evaluation records nothing, so readiness, mounts
-- and connection sums go on from what is here.
CREATE TABLE IF NOT EXISTS postgres_database_declarations (
    app             TEXT NOT NULL,
    database        TEXT NOT NULL,
    declared        INTEGER NOT NULL,
    min_major       INTEGER NOT NULL,
    port            INTEGER NOT NULL,
    connections_min INTEGER NOT NULL,
    connections_max INTEGER NOT NULL,
    -- JSON arrays of names, sorted.
    extensions      TEXT NOT NULL,
    roles           TEXT NOT NULL,
    PRIMARY KEY (app, database)
);

-- Which cluster an app's Postgres database is mapped to. A cluster with a
-- mapping naming it cannot be deleted, so `cluster` does not cascade.
CREATE TABLE IF NOT EXISTS postgres_database_mappings (
    app        TEXT NOT NULL,
    database   TEXT NOT NULL,
    cluster    TEXT NOT NULL REFERENCES postgres_clusters(name),
    adopted    INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (app, database)
);

CREATE INDEX IF NOT EXISTS postgres_database_mappings_cluster
    ON postgres_database_mappings (cluster);

-- The database and roles on a mapped cluster the runtime has recorded as an
-- app's Postgres database's, one row per role like the names table, the owner
-- role's `role` being ''. A row is written before the statement that creates
-- what it covers, so that a crash between the two leaves an object the runtime
-- recognises as its own rather than one it refuses as an operator's.
CREATE TABLE IF NOT EXISTS postgres_database_objects (
    app      TEXT NOT NULL,
    database TEXT NOT NULL,
    role     TEXT NOT NULL,
    PRIMARY KEY (app, database, role)
);

-- The extension images a cluster runs with, as a JSON array: each one's name
-- in the host catalog, its image, library directories and environment as they
-- stood when the set was worked out. The set is worked out only when a
-- restart is recorded, so a cluster keeps running the images it started with.
ALTER TABLE postgres_clusters ADD COLUMN extension_images TEXT NOT NULL DEFAULT '[]';

-- The extensions an image holds, as a JSON array of the names of its control
-- files, read once per image reference and never from a read that failed. The
-- local image id it was read from is kept, so that a reference pulled again
-- with other contents is read again.
CREATE TABLE IF NOT EXISTS postgres_extension_index (
    image      TEXT NOT NULL PRIMARY KEY,
    image_id   TEXT,
    extensions TEXT NOT NULL
);
