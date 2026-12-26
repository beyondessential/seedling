-- The host's Postgres budget, where an operator has set it. Each value is
-- NULL where it takes the default; no row is the same as both NULL.
CREATE TABLE IF NOT EXISTS postgres_budget (
    id         INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    memory     INTEGER,
    processors INTEGER
);

-- The operator's setting overrides of each cluster, by setting name.
CREATE TABLE IF NOT EXISTS postgres_cluster_overrides (
    cluster TEXT NOT NULL REFERENCES postgres_clusters(name) ON DELETE CASCADE,
    setting TEXT NOT NULL,
    value   TEXT NOT NULL,
    PRIMARY KEY (cluster, setting)
);
