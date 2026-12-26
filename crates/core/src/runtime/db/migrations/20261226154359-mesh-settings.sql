-- spec: BKP#configuration-contents
-- What an operator has set of the host's place in a mesh. The mesh process
-- keeps the rest.
CREATE TABLE mesh_settings (
    singleton   INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    description TEXT,
    -- The DNS names the host announces, as a JSON array.
    names       TEXT    NOT NULL DEFAULT '[]'
);

INSERT INTO mesh_settings (singleton) VALUES (1);

-- The further addresses given for each peer, as a JSON array.
CREATE TABLE mesh_peer_addresses (
    node_id   TEXT NOT NULL PRIMARY KEY,
    addresses TEXT NOT NULL
);

-- spec: MPRC#unreadable-state
-- spec: MPRC#reports
-- Where the runtime has got to with the mesh process.
CREATE TABLE mesh_progress (
    singleton     INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    -- Whether a mesh of one has been begun on this host.
    begun         INTEGER NOT NULL DEFAULT 0,
    -- The last of the mesh process's reports to be recorded. A series is an
    -- unsigned number, held here in the same 64 bits.
    report_series INTEGER,
    report_number INTEGER
);

INSERT INTO mesh_progress (singleton) VALUES (1);

CREATE TRIGGER backup_config_mesh_settings_update AFTER UPDATE ON mesh_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_mesh_peer_addresses_insert AFTER INSERT ON mesh_peer_addresses
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_mesh_peer_addresses_update AFTER UPDATE ON mesh_peer_addresses
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_mesh_peer_addresses_delete AFTER DELETE ON mesh_peer_addresses
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;
