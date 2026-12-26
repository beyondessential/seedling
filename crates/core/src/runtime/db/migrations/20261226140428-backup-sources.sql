-- spec: BKP#outcome
-- What the host's backups track of each backup source: a backup type with an
-- optional instance, which for an app backup is the app's name.
CREATE TABLE backup_sources (
    -- A run records its outcome by this, and it is never given out again, so
    -- a run that ends after its source is deleted records nothing on a later
    -- source of the same name.
    id                   INTEGER PRIMARY KEY AUTOINCREMENT,
    type                 TEXT    NOT NULL,
    -- Empty for a source with no instance.
    instance             TEXT    NOT NULL DEFAULT '',
    -- The latest run to have ended, in the columns up to `error`.
    run_id               TEXT,
    started_at           TEXT,
    ended_at             TEXT,
    trigger              TEXT,
    outcome              TEXT,
    snapshot_id          TEXT,
    snapshot_taken_at    TEXT,
    error                TEXT,
    -- When the latest successful run ended.
    last_success_at      TEXT,
    -- Failed and skipped runs since the latest success; the back-off follows
    -- from it, and `retry_after` is when it ends.
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    retry_after          TEXT,
    UNIQUE (type, instance)
);

INSERT INTO backup_sources
    (type, run_id, started_at, ended_at, trigger, outcome, snapshot_id,
     snapshot_taken_at, error, last_success_at, consecutive_failures, retry_after)
SELECT type, run_id, started_at, ended_at, trigger, outcome, snapshot_id,
       snapshot_taken_at, error, last_success_at, consecutive_failures, retry_after
  FROM backup_types ORDER BY type;

DROP TABLE backup_types;

-- spec: BKP#app-backups
-- The backups each app's definition declares, as it last evaluated.
CREATE TABLE app_backups (
    app              TEXT NOT NULL,
    type             TEXT NOT NULL,
    -- The names of the volumes and external volumes covered, each a JSON
    -- array.
    volumes          TEXT NOT NULL,
    external_volumes TEXT NOT NULL,
    PRIMARY KEY (app, type)
);
