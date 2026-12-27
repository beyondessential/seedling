-- spec: MSVC#exposed-services
-- The services this host exposes to its peers. The mesh process is told of them
-- and keeps no record of its own.
CREATE TABLE mesh_services (
    name           TEXT    NOT NULL PRIMARY KEY,
    port           INTEGER NOT NULL,
    protocol       TEXT    NOT NULL,
    -- A JSON array.
    tags           TEXT    NOT NULL DEFAULT '[]',
    -- Either a site service, or an app and its service. The reference keeps a
    -- site service from being deleted while it is exposed.
    target_site    TEXT    REFERENCES site_services (name),
    target_app     TEXT,
    target_service TEXT,
    target_port    INTEGER NOT NULL,
    access         TEXT    NOT NULL,
    -- spec: MSVC#access
    -- The whole node IDs of the nodes given access, as a JSON array.
    nodes          TEXT    NOT NULL DEFAULT '[]',
    -- Null for a protocol whose traffic is not compressed.
    compression    INTEGER,
    UNIQUE (port, protocol),
    CHECK ((target_site IS NULL) <> (target_app IS NULL)),
    CHECK ((target_app IS NULL) = (target_service IS NULL))
);

-- spec: SITE#mesh-endpoints
-- The whole ID of the node a mesh name stood for when the endpoint was added.
ALTER TABLE site_service_endpoints ADD COLUMN node_id TEXT;

-- spec: BKP#connection-log-files
-- The entries of the connection log that a successful backup holds, as runs of
-- numbers, until the mesh process has taken them.
CREATE TABLE mesh_connection_marks (
    series       INTEGER NOT NULL,
    first_number INTEGER NOT NULL,
    last_number  INTEGER NOT NULL,
    PRIMARY KEY (series, first_number, last_number)
);

-- spec: MPRC#connection-log-storage
-- The last of the connection log's discards to be recorded.
ALTER TABLE mesh_progress ADD COLUMN discards_series INTEGER;
ALTER TABLE mesh_progress ADD COLUMN discards_number INTEGER;

CREATE TRIGGER backup_config_mesh_services_insert AFTER INSERT ON mesh_services
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_mesh_services_update AFTER UPDATE ON mesh_services
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_mesh_services_delete AFTER DELETE ON mesh_services
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;
