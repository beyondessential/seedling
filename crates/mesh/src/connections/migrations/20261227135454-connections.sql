-- Tells this log from any other, as numbers mean nothing in another.
CREATE TABLE series (
    only   INTEGER PRIMARY KEY CHECK (only = 1),
    series INTEGER NOT NULL
);
INSERT INTO series (only, series) VALUES (1, abs(random() % 9007199254740991));

CREATE TABLE connection (
    -- Never used again, even once the last has been discarded.
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    direction   TEXT NOT NULL CHECK (direction IN ('in', 'out')),
    node        BLOB NOT NULL,
    description TEXT,
    service     TEXT,
    port        INTEGER NOT NULL,
    protocol    TEXT NOT NULL CHECK (protocol IN ('tcp', 'udp')),
    state       TEXT NOT NULL CHECK (state IN ('open', 'closed', 'lost', 'refused')),
    reason      TEXT,
    count       INTEGER NOT NULL DEFAULT 1,
    opened_ms   INTEGER NOT NULL,
    closed_ms   INTEGER,
    sent        INTEGER,
    received    INTEGER,
    -- When the entry stops changing, which for refusals can be yet to come.
    ended_ms    INTEGER,
    backed_up   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX connection_by_node ON connection (node, id);
CREATE INDEX connection_by_service ON connection (service, id);
CREATE INDEX connection_by_end ON connection (backed_up, ended_ms);
CREATE INDEX connection_refused ON connection (ended_ms)
    WHERE backed_up = 0 AND state = 'refused';
CREATE INDEX connection_open ON connection (id) WHERE state = 'open';

-- What went for want of space without a backup holding it, until the runtime
-- has heard.
CREATE TABLE discarded (
    number    INTEGER PRIMARY KEY AUTOINCREMENT,
    oldest_ms INTEGER NOT NULL,
    newest_ms INTEGER NOT NULL
);
