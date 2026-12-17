-- The names and passwords allocated for an app's Postgres databases and their
-- roles, recorded by the commit that adopted the evaluation proposing them.
--
-- One row per role, the owner role's `role` being '' so the key is never NULL.
-- Every role of one database carries that database's name, which they share.
-- The rows outlive a definition that stops declaring the database or role, and
-- are discarded when the app is deregistered.
--
-- `dbname` and `role_name` are unique across the host, held databases' names
-- included, so that the check that a proposed name is free and the taking of
-- it are one step: a second writer racing this one loses on the index rather
-- than on a read that passed a moment earlier. The database-name index is
-- partial so that only the owner role's row holds the database's name against
-- other databases, leaving the additional roles' rows to repeat it freely.
CREATE TABLE IF NOT EXISTS postgres_database_names (
    app       TEXT NOT NULL,
    database  TEXT NOT NULL,
    role      TEXT NOT NULL,
    dbname    TEXT NOT NULL,
    role_name TEXT NOT NULL,
    password_ciphertext BLOB NOT NULL,
    PRIMARY KEY (app, database, role)
);

CREATE UNIQUE INDEX IF NOT EXISTS postgres_database_names_dbname
    ON postgres_database_names (dbname) WHERE role = '';

CREATE UNIQUE INDEX IF NOT EXISTS postgres_database_names_role_name
    ON postgres_database_names (role_name);
