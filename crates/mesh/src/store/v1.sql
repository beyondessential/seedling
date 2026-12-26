CREATE TABLE node (
    only    INTEGER PRIMARY KEY CHECK (only = 1),
    mesh    BLOB,
    ran_ms  INTEGER NOT NULL DEFAULT 0
);
INSERT INTO node (only) VALUES (1);

CREATE TABLE identity (
    node     BLOB PRIMARY KEY,
    position INTEGER NOT NULL,
    counter  INTEGER
);

-- Identities whose key files are to go, whether or not they got as far as
-- being used.
CREATE TABLE key_to_discard (node BLOB PRIMARY KEY);

CREATE TABLE seen (node BLOB PRIMARY KEY, signed BLOB NOT NULL);

CREATE TABLE stealth_secret (
    id                BLOB PRIMARY KEY,
    number            INTEGER NOT NULL,
    secret_ciphertext BLOB NOT NULL,
    signed_ciphertext BLOB
);
CREATE TABLE retired_secret (id BLOB PRIMARY KEY);
CREATE TABLE limited_secret (
    position          INTEGER PRIMARY KEY,
    signed_ciphertext BLOB NOT NULL
);

CREATE TABLE announcement (
    node       BLOB PRIMARY KEY,
    newest     BLOB NOT NULL,
    understood BLOB
);

-- Encrypted, all of them, since one of a kind not known here could hold
-- anything.
CREATE TABLE statement (
    number            INTEGER PRIMARY KEY AUTOINCREMENT,
    id                BLOB NOT NULL UNIQUE,
    signed_ciphertext BLOB NOT NULL
);
CREATE TABLE decision (entry BLOB PRIMARY KEY, accepted INTEGER NOT NULL);

CREATE TABLE root (
    node   BLOB PRIMARY KEY,
    host   INTEGER NOT NULL,
    signer INTEGER NOT NULL
);
CREATE TABLE heard (
    node     BLOB PRIMARY KEY,
    at_ms    INTEGER NOT NULL,
    clock_ms INTEGER
);
CREATE TABLE contact (
    node              BLOB PRIMARY KEY,
    addresses         TEXT NOT NULL,
    last_connected_ms INTEGER,
    idle              INTEGER NOT NULL
);
CREATE TABLE learned_address (
    position INTEGER PRIMARY KEY,
    address  TEXT NOT NULL,
    at_ms    INTEGER NOT NULL,
    clock_ms INTEGER NOT NULL
);

CREATE TABLE invite (
    id                BLOB PRIMARY KEY,
    token_ciphertext  BLOB NOT NULL,
    secret_ciphertext BLOB NOT NULL,
    host              INTEGER NOT NULL,
    signer            INTEGER NOT NULL,
    issued_ms         INTEGER NOT NULL,
    expires_ms        INTEGER NOT NULL,
    held_for          BLOB
);

-- Tells the reports here apart from those of a node discarded before this one,
-- which had the same numbers.
CREATE TABLE report_series (series INTEGER NOT NULL);
INSERT INTO report_series (series) VALUES (abs(random() % 9007199254740991));

CREATE TABLE report (
    number INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms  INTEGER NOT NULL,
    what   TEXT NOT NULL,
    actor  TEXT
);

-- When another machine last showed itself under one of this node's identities.
CREATE TABLE shared_identity (node BLOB PRIMARY KEY, last_ms INTEGER NOT NULL);

-- The identities that an operator asked this host to give up, until it's done.
CREATE TABLE departing (node BLOB PRIMARY KEY, actor TEXT);

CREATE TABLE told (
    only INTEGER PRIMARY KEY CHECK (only = 1),
    told TEXT NOT NULL
);
