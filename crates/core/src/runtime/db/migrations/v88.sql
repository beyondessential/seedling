-- The operator's Canopy DNS settings: whether publishing is on, and the
-- addresses names are published at, as a JSON array of canonical address text
-- in the order the operator gave them. Kept apart from the registration, so a
-- deregistration leaves them. No row means they were never changed.
CREATE TABLE canopy_dns_settings (
    singleton  INTEGER PRIMARY KEY CHECK (singleton = 1),
    enabled    INTEGER NOT NULL,
    addresses  TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- What the runtime knows of each hostname's name registration in Canopy.
--
-- `accepted_*` hold the accepted name, all set or all null. `sending_*` hold a
-- registration naming addresses that was sent and whose answer was not read,
-- which counts as accepted for withdrawing until a later request is answered.
-- `last_*` describe the latest request. `wait_until` is when a refused request
-- may next be made, and `wait_withdrawal` whether the refusal was of a
-- withdrawal. `failing_*` hold when Canopy began to give errors other than
-- refusals and failures to make contact, the latest such error, and its
-- reason.
CREATE TABLE canopy_dns_names (
    hostname           TEXT PRIMARY KEY,
    accepted_addresses TEXT,
    accepted_type      TEXT,
    accepted_at        INTEGER,
    published          INTEGER,
    sending_addresses  TEXT,
    sending_type       TEXT,
    last_at            INTEGER,
    last_withdrawal    INTEGER,
    last_outcome       TEXT,
    last_reason        TEXT,
    wait_until         INTEGER,
    wait_withdrawal    INTEGER,
    failing_since      INTEGER,
    failing_latest     INTEGER,
    failing_reason     TEXT
);
