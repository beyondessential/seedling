-- The schema the numbered migrations left, with the rows every new database
-- starts with. Generated from a database they built, and never edited.


CREATE TABLE world_observations (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    recorded_at INTEGER NOT NULL,
    instance_id TEXT    NOT NULL,
    obs_kind    TEXT    NOT NULL,
    payload     TEXT    NOT NULL
);

CREATE TABLE autonomous_operations (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    recorded_at  INTEGER NOT NULL,
    instance_id  TEXT    NOT NULL,
    operation    TEXT    NOT NULL,
    provenance   TEXT    NOT NULL,
    outcome      TEXT,
    completed_at INTEGER
);

CREATE TABLE action_log (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    recorded_at        INTEGER NOT NULL,
    operation_id       TEXT    NOT NULL,
    app                TEXT    NOT NULL,
    action_name        TEXT    NOT NULL,
    call_index         INTEGER NOT NULL,
    call_kind          TEXT    NOT NULL,
    resources          TEXT    NOT NULL,
    barrier_state      TEXT,
    barrier_deadline   INTEGER,
    barrier_satisfied  INTEGER,
    barrier_started_at INTEGER, extra TEXT, barriers TEXT, begun INTEGER NOT NULL DEFAULT 0,
    UNIQUE (operation_id, call_index)
);

CREATE TABLE caddy_state (
    singleton        INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    active_container TEXT    NOT NULL
);

CREATE TABLE caddy_proxy_config (
    singleton   INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    config_json TEXT    NOT NULL
);

CREATE TABLE registered_apps (
    name      TEXT    PRIMARY KEY,
    installed INTEGER NOT NULL DEFAULT 0
, uninstalling INTEGER NOT NULL DEFAULT 0, current_generation INTEGER NOT NULL DEFAULT 0, install_seq INTEGER, set_up INTEGER NOT NULL DEFAULT 0);

CREATE TABLE authorized_keys (
    fingerprint TEXT    PRIMARY KEY,
    label       TEXT    NOT NULL,
    added_at    INTEGER NOT NULL
);

CREATE TABLE params (
    app_name   TEXT NOT NULL,
    param_name TEXT NOT NULL,
    value      TEXT NOT NULL,
    PRIMARY KEY (app_name, param_name)
);

CREATE TABLE "resource_instances" (
    id           TEXT    PRIMARY KEY,
    app          TEXT    NOT NULL,
    kind         TEXT    NOT NULL,
    name         TEXT,
    is_scaled    INTEGER NOT NULL DEFAULT 0,
    display_name TEXT    NOT NULL,
    created_at   INTEGER NOT NULL
);

CREATE TABLE faults (
    id            TEXT PRIMARY KEY,
    app           TEXT NOT NULL,
    resource_type TEXT,
    resource_name TEXT,
    instance_id   TEXT,
    kind          TEXT NOT NULL,
    timestamp     TEXT NOT NULL,
    description   TEXT NOT NULL,
    cleared_at    TEXT
, subject TEXT NOT NULL DEFAULT '');

CREATE TABLE dynamic_resources (
    instance_id  TEXT PRIMARY KEY,
    app          TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    kind         TEXT NOT NULL,
    display_name TEXT NOT NULL
, resource_name TEXT, description TEXT, creator TEXT NOT NULL DEFAULT 'operation'
    CHECK (creator IN ('operation', 'shell_session', 'gate_check')));

CREATE TABLE allowed_registries (
    registry TEXT PRIMARY KEY
);

CREATE TABLE scaling_decisions (
    app        TEXT    NOT NULL,
    deployment TEXT    NOT NULL,
    scale      INTEGER NOT NULL,
    updated_at TEXT    NOT NULL,
    PRIMARY KEY (app, deployment)
);

CREATE TABLE site_volumes (
    name       TEXT PRIMARY KEY,
    kind       TEXT NOT NULL,
    host_path  TEXT,
    created_at TEXT NOT NULL
, source_app    TEXT, source_volume TEXT);

CREATE TABLE external_volume_mappings (
    app           TEXT    NOT NULL,
    external_name TEXT    NOT NULL,
    target_kind   TEXT    NOT NULL,
    target_app    TEXT,
    target_volume TEXT    NOT NULL,
    read_only     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (app, external_name)
);

CREATE TABLE generations (
    app            TEXT    NOT NULL,
    generation     INTEGER NOT NULL,
    created_at     TEXT    NOT NULL,
    kind           TEXT    NOT NULL,
    bundle_hash    TEXT    NOT NULL,
    provenance TEXT,
    PRIMARY KEY (app, generation)
);

CREATE TABLE action_schedules (
    app           TEXT NOT NULL,
    action        TEXT NOT NULL,
    cronexpr      TEXT NOT NULL,
    last_fired_at TEXT,
    PRIMARY KEY (app, action, cronexpr)
);

CREATE TABLE restart_generations (
    app        TEXT    NOT NULL,
    deployment TEXT    NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT,
    PRIMARY KEY (app, deployment)
);

CREATE TABLE stopped_resources (
    app  TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (app, kind, name)
);

CREATE TABLE secret_params (
    app_name   TEXT NOT NULL,
    param_name TEXT NOT NULL,
    ciphertext BLOB NOT NULL,
    PRIMARY KEY (app_name, param_name)
);

CREATE TABLE templates (
    name        TEXT    PRIMARY KEY,
    description TEXT,
    created_at  TEXT    NOT NULL
, bundle_hash TEXT, provenance TEXT);

CREATE TABLE image_pins (
    app         TEXT NOT NULL,
    reference   TEXT NOT NULL,
    pinned_at   INTEGER NOT NULL, expires_at INTEGER NULL,
    PRIMARY KEY (app, reference)
);

CREATE TABLE image_tracking (
    image_id        TEXT PRIMARY KEY,
    first_seen_at   INTEGER NOT NULL,
    last_used_at    INTEGER NOT NULL
);

CREATE TABLE image_references (
    reference    TEXT PRIMARY KEY,
    image_id     TEXT NOT NULL,
    observed_at  INTEGER NOT NULL
);

CREATE TABLE site_services (
    name        TEXT PRIMARY KEY,
    description TEXT,
    created_at  TEXT NOT NULL
);

CREATE TABLE external_service_mappings (
    app            TEXT NOT NULL,
    external_name  TEXT NOT NULL,
    target_kind    TEXT NOT NULL,
    target_app     TEXT,
    target_service TEXT NOT NULL,
    PRIMARY KEY (app, external_name)
);

CREATE TABLE "site_service_endpoints" (
    site_service TEXT    NOT NULL REFERENCES site_services(name) ON DELETE CASCADE,
    service_port INTEGER NOT NULL,
    protocol     TEXT    NOT NULL,
    remote_host  TEXT    NOT NULL,
    remote_port  INTEGER NOT NULL,
    PRIMARY KEY (site_service, service_port, protocol, remote_host, remote_port)
);

CREATE TABLE tls_dns_providers (
    name              TEXT PRIMARY KEY,
    kind              TEXT NOT NULL,
    config_ciphertext BLOB NOT NULL,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

CREATE TABLE tls_acme_accounts (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT,
    directory_url          TEXT NOT NULL,
    contact_email          TEXT NOT NULL,
    account_key_ciphertext BLOB NOT NULL,
    account_url            TEXT NOT NULL,
    created_at             INTEGER NOT NULL,
    updated_at             INTEGER NOT NULL,
    UNIQUE (directory_url, contact_email)
);

CREATE TABLE tls_settings (
    singleton     INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    contact_email TEXT    NOT NULL DEFAULT '',
    updated_at    INTEGER NOT NULL DEFAULT 0
, cert_profile TEXT);

CREATE TABLE tls_cert_attempts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    hostname     TEXT NOT NULL,
    triggered_by TEXT NOT NULL
        CHECK (triggered_by IN ('on_demand', 'manual', 'renewal')),
    started_at   INTEGER NOT NULL,
    finished_at  INTEGER,
    outcome      TEXT NOT NULL
        CHECK (outcome IN ('pending', 'success', 'failure')),
    cert_id      INTEGER REFERENCES tls_certificates(id) ON DELETE SET NULL,
    error        TEXT
);

CREATE TABLE tls_cert_retry_blocks (
    hostname    TEXT PRIMARY KEY,
    set_at      INTEGER NOT NULL,
    set_by      TEXT NOT NULL CHECK (set_by IN ('auto', 'operator')),
    reason      TEXT
);

CREATE TABLE tls_cert_force_retry (
    hostname     TEXT PRIMARY KEY,
    requested_at INTEGER NOT NULL
);

CREATE TABLE site_ingresses (
    name                TEXT    NOT NULL PRIMARY KEY,
    hostname            TEXT    NOT NULL,
    description         TEXT,
    -- 'manual' | 'discovered'
    source              TEXT    NOT NULL,
    -- non-NULL iff source='discovered': the provider identifier
    -- (currently 'tailscale').
    discovered_provider TEXT,
    -- non-NULL iff source='discovered': the stable, opaque key the
    -- provider uses to identify the host (e.g. Tailscale node id).
    -- Surviving hostname renames means we update `hostname` in place
    -- and keep attachments bound.
    discovered_key      TEXT,
    -- 'acme' | 'tailscale' | 'internal' | 'none'
    tls_provider        TEXT    NOT NULL,
    -- Discovery temporarily lost the source (e.g. tailscaled down or
    -- logged out): the row is preserved so attachments survive transient
    -- outages, but the runtime stops trying to issue/serve until cleared.
    stale               INTEGER NOT NULL DEFAULT 0,
    created_at          TEXT    NOT NULL,
    -- One discovered entry per (provider, key); a manual ingress has
    -- both columns NULL and is exempt from this constraint thanks to
    -- SQLite's NULL-distinct unique semantics.
    UNIQUE (discovered_provider, discovered_key)
);

CREATE TABLE site_ingress_attachments (
    site_ingress           TEXT    NOT NULL REFERENCES site_ingresses(name) ON DELETE CASCADE,
    port                   INTEGER NOT NULL,
    -- 'tcp' | 'udp' | 'http' | 'http2'
    protocol               TEXT    NOT NULL,
    -- 'forward' | 'redirect'
    target_kind            TEXT    NOT NULL,
    -- forward: target app name and app service name
    target_app             TEXT,
    target_service         TEXT,
    -- redirect: response URL, status code, and whether to keep the
    -- request path on the redirect (1) or send the URL verbatim (0).
    redirect_url           TEXT,
    redirect_code          INTEGER,
    redirect_preserve_path INTEGER,
    created_at             TEXT    NOT NULL,
    PRIMARY KEY (site_ingress, port, protocol)
);

CREATE TABLE instance_restarts (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    instance_id   TEXT    NOT NULL,
    app           TEXT    NOT NULL,
    resource_type TEXT,
    resource_name TEXT,
    generation    INTEGER,
    recorded_at   INTEGER NOT NULL,
    cause         TEXT    NOT NULL,
    exit_code     INTEGER,
    exit_kind     TEXT
);

CREATE TABLE instance_restart_counters (
    instance_id TEXT    PRIMARY KEY,
    counter     INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE restart_settings (
    singleton   INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    threshold   INTEGER NOT NULL DEFAULT 5,
    window_secs INTEGER NOT NULL DEFAULT 1800,
    updated_at  INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE app_priorities (
    app        TEXT NOT NULL PRIMARY KEY,
    priority   TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE definition_bundles (
    hash     TEXT PRIMARY KEY,
    contents BLOB NOT NULL
);

CREATE TABLE canopy_apps (
    app        TEXT PRIMARY KEY,
    type       TEXT NOT NULL,
    last_grade TEXT
);

CREATE TABLE "tls_policies" (
    hostname     TEXT PRIMARY KEY,
    strategy     TEXT NOT NULL
        CHECK (strategy IN ('acme_dns', 'manual', 'canopy')),
    dns_provider TEXT REFERENCES tls_dns_providers(name) ON DELETE RESTRICT,
    cert_id      INTEGER,
    updated_at   INTEGER NOT NULL,
    CHECK (
        (strategy = 'acme_dns' AND dns_provider IS NOT NULL AND cert_id IS NULL) OR
        (strategy = 'manual'   AND cert_id IS NOT NULL AND dns_provider IS NULL) OR
        (strategy = 'canopy'   AND cert_id IS NULL AND dns_provider IS NULL)
    )
);

CREATE TABLE "tls_certificates" (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    hostname           TEXT NOT NULL,
    state              TEXT NOT NULL
        CHECK (state IN ('csr_pending', 'active', 'superseded', 'failed', 'revoked')),
    cert_pem           TEXT,
    csr_pem            TEXT,
    key_ciphertext     BLOB NOT NULL,
    key_type           TEXT NOT NULL,
    issuer             TEXT,
    not_before         INTEGER,
    not_after          INTEGER,
    serial             TEXT,
    self_signed        INTEGER NOT NULL DEFAULT 0,
    note               TEXT,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    origin             TEXT NOT NULL DEFAULT 'manual'
        CHECK (origin IN ('manual', 'csr', 'acme_dns', 'tailscale', 'canopy')),
    acme_account_id    INTEGER REFERENCES tls_acme_accounts(id) ON DELETE RESTRICT,
    ari_window_start   INTEGER,
    ari_window_end     INTEGER,
    ari_polled_at      INTEGER,
    requested_hostnames TEXT, renews INTEGER REFERENCES tls_certificates(id) ON DELETE SET NULL, ari_next_poll_at INTEGER);

CREATE TABLE tls_chain_state (
    hostname            TEXT PRIMARY KEY,
    replacing_cert_id   INTEGER,
    replacing_not_after INTEGER,
    step                INTEGER NOT NULL,
    step_since          INTEGER NOT NULL,
    open_order_since    INTEGER,
    last_error          TEXT,
    retry_not_before    INTEGER,
    updated_at          INTEGER NOT NULL
, csr_rejected INTEGER NOT NULL DEFAULT 0);

CREATE TABLE tls_cert_index (
    cert_id     INTEGER PRIMARY KEY
        REFERENCES tls_certificates(id) ON DELETE CASCADE,
    self_issued INTEGER
);

CREATE TABLE tls_cert_sans (
    cert_id INTEGER NOT NULL
        REFERENCES tls_cert_index(cert_id) ON DELETE CASCADE,
    san     TEXT NOT NULL,
    PRIMARY KEY (cert_id, san)
);

CREATE TABLE pod_networks (
    network_name TEXT NOT NULL PRIMARY KEY,
    kind         INTEGER NOT NULL,
    slot         INTEGER NOT NULL,
    UNIQUE (kind, slot)
);

CREATE TABLE revoked_keys (
    fingerprint TEXT NOT NULL PRIMARY KEY,
    revoked_at  INTEGER NOT NULL
);

CREATE TABLE external_volume_states (
    instance_id TEXT NOT NULL PRIMARY KEY REFERENCES resource_instances (id) ON DELETE CASCADE,
    state       TEXT NOT NULL,
    changed_at  INTEGER NOT NULL
);

CREATE TABLE service_addresses (
    instance_id TEXT NOT NULL PRIMARY KEY REFERENCES resource_instances (id) ON DELETE CASCADE,
    suffix      TEXT NOT NULL UNIQUE
);

CREATE TABLE anonymous_volumes (
    instance_id TEXT NOT NULL,
    app         TEXT NOT NULL,
    volume      TEXT NOT NULL,
    tmpfs       INTEGER NOT NULL,
    PRIMARY KEY (instance_id, volume, tmpfs)
);

CREATE TABLE generation_params (
    app                       TEXT    NOT NULL,
    generation                INTEGER NOT NULL,
    param_name                TEXT    NOT NULL,
    previous_value            TEXT,
    previous_value_ciphertext BLOB,
    new_value                 TEXT,
    new_value_ciphertext      BLOB,
    PRIMARY KEY (app, generation, param_name),
    FOREIGN KEY (app, generation) REFERENCES generations (app, generation)
        ON DELETE CASCADE
);

CREATE TABLE "queued_operations" (
    seq               INTEGER PRIMARY KEY AUTOINCREMENT,
    operation_id      TEXT NOT NULL UNIQUE,
    app               TEXT NOT NULL,
    action            TEXT,
    gate              TEXT,
    trigger           TEXT NOT NULL,
    generation        INTEGER NOT NULL,
    params_ciphertext BLOB NOT NULL,
    actor             TEXT,
    CHECK ((action IS NULL) != (gate IS NULL))
);

CREATE TABLE "current_operation" (
    singleton         INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    operation_id      TEXT NOT NULL,
    app               TEXT NOT NULL,
    action_name       TEXT,
    gate              TEXT,
    generation        INTEGER NOT NULL DEFAULT 0,
    params_ciphertext BLOB,
    cancel_requested  INTEGER NOT NULL DEFAULT 0,
    volume_bindings   TEXT, seed_ciphertext BLOB,
    CHECK ((action_name IS NULL) != (gate IS NULL))
);

CREATE TABLE gate_records (
    app                  TEXT    NOT NULL,
    gate                 TEXT    NOT NULL,
    key_digest           BLOB,
    success_generation   INTEGER,
    valid                INTEGER NOT NULL DEFAULT 0,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    last_failure_at      TEXT,
    last_failure         TEXT,
    paused_key_digest    BLOB,
    failed_key_digest    BLOB,
    check_failures       INTEGER NOT NULL DEFAULT 0,
    check_unavailable_at TEXT,
    check_unavailable    TEXT,
    last_checked_at      TEXT,
    PRIMARY KEY (app, gate)
);

CREATE TABLE gate_holds (
    app  TEXT NOT NULL,
    gate TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (app, gate, kind, name)
);

CREATE TABLE app_seeds (
    app_name   TEXT PRIMARY KEY NOT NULL,
    ciphertext BLOB NOT NULL
);

CREATE TABLE app_seed_backfill (
    singleton INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1)
);

CREATE TABLE breakers (
    app TEXT NOT NULL,
    subject TEXT NOT NULL,
    digest BLOB NOT NULL,
    generation INTEGER NOT NULL,
    tripped_at TEXT NOT NULL,
    PRIMARY KEY (app, subject)
);

CREATE TABLE canopy_registration (
    singleton             INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    registration_id       TEXT NOT NULL,
    server_id             TEXT NOT NULL,
    device_id             TEXT NOT NULL,
    api_url               TEXT NOT NULL,
    device_key_ciphertext BLOB NOT NULL,
    registered_at         TEXT NOT NULL,
    last_contact_at       TEXT,
    report_at             TEXT,
    report_ok             INTEGER,
    report_error          TEXT
, host_report_at TEXT, host_report_ok INTEGER, host_report_error TEXT);

CREATE TABLE canopy_dns_settings (
    singleton  INTEGER PRIMARY KEY CHECK (singleton = 1),
    enabled    INTEGER NOT NULL,
    addresses  TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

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

CREATE TABLE backup_types (
    type                 TEXT    NOT NULL PRIMARY KEY,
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
    retry_after          TEXT
);

CREATE TABLE backup_unsent_reports (
    seq    INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT    NOT NULL UNIQUE,
    report TEXT    NOT NULL
);

CREATE TABLE backup_config_state (
    singleton           INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    change_seq          INTEGER NOT NULL DEFAULT 0,
    synced_seq          INTEGER NOT NULL DEFAULT 0,
    synced_registration TEXT
);

CREATE TABLE canopy_applications (
    app        TEXT NOT NULL,
    type       TEXT NOT NULL,
    last_grade TEXT,
    PRIMARY KEY (app, type)
);

CREATE TABLE canopy_resource_applications (
    app           TEXT NOT NULL,
    resource_type TEXT NOT NULL,
    resource_name TEXT NOT NULL,
    type          TEXT NOT NULL,
    PRIMARY KEY (app, resource_type, resource_name)
);

CREATE TABLE check_reports (
    app         TEXT    NOT NULL,
    pod_type    TEXT    NOT NULL,
    pod_name    TEXT    NOT NULL,
    anonymous   INTEGER NOT NULL,
    accepted_at TEXT    NOT NULL,
    valid_for   INTEGER NOT NULL,
    checks      TEXT    NOT NULL,
    PRIMARY KEY (app, pod_type, pod_name, anonymous)
);

CREATE TABLE canopy_source_reports (
    registration_id TEXT    NOT NULL,
    source          TEXT    NOT NULL,
    at              TEXT    NOT NULL,
    ok              INTEGER NOT NULL,
    error           TEXT,
    PRIMARY KEY (registration_id, source)
);

CREATE TABLE nat64_translator (
    singleton INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    link      TEXT    NOT NULL
);

CREATE TABLE id_ranges (
    base        INTEGER PRIMARY KEY,
    holder_kind TEXT    NOT NULL,
    holder_id   TEXT    NOT NULL,
    record_name TEXT    NOT NULL UNIQUE,
    published   INTEGER NOT NULL DEFAULT 0,
    released    INTEGER NOT NULL DEFAULT 0,
    UNIQUE (holder_kind, holder_id)
);

CREATE TABLE postgres_clusters (
    name          TEXT NOT NULL PRIMARY KEY,
    major         INTEGER NOT NULL,
    base_image    TEXT NOT NULL,
    -- The user and group the base image runs PostgreSQL as, which own the
    -- cluster's data and socket directories.
    uid           INTEGER NOT NULL,
    gid           INTEGER NOT NULL,
    budget_weight REAL NOT NULL,
    created_at    TEXT NOT NULL
, version TEXT, extension_images TEXT NOT NULL DEFAULT '[]');

CREATE TABLE postgres_catalog_fetched (
    kind         TEXT NOT NULL,
    major        INTEGER NOT NULL,
    name         TEXT NOT NULL,
    image        TEXT NOT NULL,
    library_dirs TEXT NOT NULL,
    env          TEXT NOT NULL,
    PRIMARY KEY (kind, major, name)
);

CREATE TABLE postgres_catalog_operator (
    kind         TEXT NOT NULL,
    major        INTEGER NOT NULL,
    name         TEXT NOT NULL,
    image        TEXT NOT NULL,
    library_dirs TEXT NOT NULL,
    env          TEXT NOT NULL,
    PRIMARY KEY (kind, major, name)
);

CREATE TABLE postgres_catalog_state (
    id         INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    fetched_at TEXT NOT NULL
);

CREATE TABLE postgres_database_names (
    app       TEXT NOT NULL,
    database  TEXT NOT NULL,
    role      TEXT NOT NULL,
    dbname    TEXT NOT NULL,
    role_name TEXT NOT NULL,
    password_ciphertext BLOB NOT NULL,
    PRIMARY KEY (app, database, role)
);

CREATE TABLE postgres_budget (
    id         INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    memory     INTEGER,
    processors INTEGER
);

CREATE TABLE postgres_cluster_overrides (
    cluster TEXT NOT NULL REFERENCES postgres_clusters(name) ON DELETE CASCADE,
    setting TEXT NOT NULL,
    value   TEXT NOT NULL,
    PRIMARY KEY (cluster, setting)
);

CREATE TABLE postgres_database_declarations (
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

CREATE TABLE postgres_database_mappings (
    app        TEXT NOT NULL,
    database   TEXT NOT NULL,
    cluster    TEXT NOT NULL REFERENCES postgres_clusters(name),
    adopted    INTEGER NOT NULL,
    created_at TEXT NOT NULL, adopting INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (app, database)
);

CREATE TABLE postgres_database_objects (
    app      TEXT NOT NULL,
    database TEXT NOT NULL,
    role     TEXT NOT NULL,
    PRIMARY KEY (app, database, role)
);

CREATE TABLE postgres_extension_index (
    image      TEXT NOT NULL PRIMARY KEY,
    image_id   TEXT,
    extensions TEXT NOT NULL
);

CREATE TABLE event_history (
    event_id      INTEGER NOT NULL PRIMARY KEY,
    -- Microseconds since the Unix epoch, never greater than `event_id`, but
    -- for an `EventsDropped` marker, which carries the time of the event it
    -- comes before and an identifier one less than that event's.
    occurred_at   INTEGER NOT NULL,
    type          TEXT NOT NULL,
    app           TEXT,
    actor_kind    TEXT,
    actor_id      TEXT,
    actor_display TEXT,
    -- The whole event as JSON, masked before it was recorded.
    event         TEXT NOT NULL
);

CREATE TABLE postgres_held_databases (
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

CREATE TABLE postgres_held_database_roles (
    held_id            TEXT NOT NULL
        REFERENCES postgres_held_databases(id) ON DELETE CASCADE,
    role               TEXT NOT NULL,
    role_name          TEXT NOT NULL UNIQUE,
    recorded_role_name TEXT NOT NULL,
    PRIMARY KEY (held_id, role)
);

-- Before the triggers, which count writes to some of these tables.
INSERT INTO allowed_registries (registry) VALUES ('docker.io');
INSERT INTO allowed_registries (registry) VALUES ('ghcr.io');
INSERT INTO tls_settings (singleton, contact_email, updated_at, cert_profile) VALUES (1, '', 0, NULL);
INSERT INTO restart_settings (singleton, threshold, window_secs, updated_at) VALUES (1, 5, 1800, 0);
INSERT INTO app_seed_backfill (singleton) VALUES (1);
INSERT INTO backup_config_state (singleton, change_seq, synced_seq, synced_registration) VALUES (1, 0, 0, NULL);

CREATE UNIQUE INDEX idx_singleton_unique
    ON resource_instances (app, kind, name)
    WHERE is_scaled = 0;

CREATE INDEX idx_world_observations_instance
    ON world_observations (instance_id, recorded_at);

CREATE INDEX idx_autonomous_operations_instance
    ON autonomous_operations (instance_id, recorded_at);

CREATE INDEX idx_action_log_operation
    ON action_log (operation_id, call_index);

CREATE INDEX idx_faults_active_app
    ON faults (app, cleared_at)
    WHERE cleared_at IS NULL;

CREATE INDEX idx_generations_app
    ON generations (app, generation DESC);

CREATE INDEX image_pins_reference_idx
    ON image_pins (reference);

CREATE INDEX image_references_image_id_idx
    ON image_references (image_id);

CREATE INDEX image_pins_expires_at_idx
    ON image_pins (expires_at);

CREATE INDEX tls_cert_attempts_hostname_started
    ON tls_cert_attempts (hostname, started_at DESC);

CREATE INDEX site_ingresses_hostname_idx ON site_ingresses(hostname);

CREATE INDEX idx_instance_restarts_instance
    ON instance_restarts (instance_id, recorded_at);

CREATE INDEX idx_instance_restarts_app
    ON instance_restarts (app, recorded_at);

CREATE UNIQUE INDEX faults_active_key
    ON faults (app, kind, subject)
    WHERE cleared_at IS NULL;

CREATE INDEX tls_certificates_hostname_state
    ON tls_certificates (hostname, state);

CREATE INDEX tls_certificates_state_origin
    ON tls_certificates (state, origin);

CREATE UNIQUE INDEX tls_certificates_one_pending_renewal
    ON tls_certificates(renews)
    WHERE state = 'csr_pending' AND renews IS NOT NULL;

CREATE INDEX tls_cert_sans_san ON tls_cert_sans (san);

CREATE INDEX anonymous_volumes_by_volume ON anonymous_volumes (volume, tmpfs);

CREATE INDEX anonymous_volumes_by_app ON anonymous_volumes (app);

CREATE INDEX generation_params_by_name
    ON generation_params (app, param_name, generation DESC);

CREATE UNIQUE INDEX postgres_database_names_dbname
    ON postgres_database_names (dbname) WHERE role = '';

CREATE UNIQUE INDEX postgres_database_names_role_name
    ON postgres_database_names (role_name);

CREATE INDEX postgres_database_mappings_cluster
    ON postgres_database_mappings (cluster);

CREATE INDEX event_history_type ON event_history (type, event_id);

CREATE INDEX event_history_app
    ON event_history (app, event_id) WHERE app IS NOT NULL;

CREATE INDEX event_history_actor
    ON event_history (actor_kind, actor_id, event_id)
    WHERE actor_kind IS NOT NULL AND actor_id IS NOT NULL;

CREATE INDEX event_history_occurred_at ON event_history (occurred_at);

CREATE INDEX postgres_held_databases_cluster
    ON postgres_held_databases (cluster);

CREATE TRIGGER ext_svc_map_site_target_ins
BEFORE INSERT ON external_service_mappings
WHEN NEW.target_kind = 'site'
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (SELECT 1 FROM site_services WHERE name = NEW.target_service)
        THEN RAISE(ABORT, 'external_service_mappings: target site service does not exist')
    END;
END;

CREATE TRIGGER ext_svc_map_site_target_upd
BEFORE UPDATE OF target_kind, target_service ON external_service_mappings
WHEN NEW.target_kind = 'site'
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (SELECT 1 FROM site_services WHERE name = NEW.target_service)
        THEN RAISE(ABORT, 'external_service_mappings: target site service does not exist')
    END;
END;

CREATE TRIGGER site_services_restrict_if_mapped
BEFORE DELETE ON site_services
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM external_service_mappings
            WHERE target_kind = 'site' AND target_service = OLD.name
        )
        THEN RAISE(ABORT, 'site_services: external_service_mappings still target this site service')
    END;
END;

CREATE TRIGGER tls_certificates_pem_changed
AFTER UPDATE OF cert_pem ON tls_certificates
WHEN OLD.cert_pem IS NOT NEW.cert_pem
BEGIN
    DELETE FROM tls_cert_index WHERE cert_id = NEW.id;
END;

CREATE TRIGGER backup_config_registered_apps_insert AFTER INSERT ON registered_apps
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_registered_apps_update AFTER UPDATE OF name, current_generation ON registered_apps
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_registered_apps_delete AFTER DELETE ON registered_apps
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_generations_insert AFTER INSERT ON generations
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_generations_update AFTER UPDATE ON generations
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_generations_delete AFTER DELETE ON generations
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_params_insert AFTER INSERT ON params
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_params_update AFTER UPDATE ON params
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_params_delete AFTER DELETE ON params
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_secret_params_insert AFTER INSERT ON secret_params
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_secret_params_update AFTER UPDATE ON secret_params
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_secret_params_delete AFTER DELETE ON secret_params
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_app_seeds_insert AFTER INSERT ON app_seeds
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_app_seeds_update AFTER UPDATE ON app_seeds
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_app_seeds_delete AFTER DELETE ON app_seeds
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_app_priorities_insert AFTER INSERT ON app_priorities
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_app_priorities_update AFTER UPDATE ON app_priorities
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_app_priorities_delete AFTER DELETE ON app_priorities
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_scaling_decisions_insert AFTER INSERT ON scaling_decisions
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_scaling_decisions_update AFTER UPDATE ON scaling_decisions
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_scaling_decisions_delete AFTER DELETE ON scaling_decisions
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_stopped_resources_insert AFTER INSERT ON stopped_resources
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_stopped_resources_update AFTER UPDATE ON stopped_resources
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_stopped_resources_delete AFTER DELETE ON stopped_resources
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_action_schedules_insert AFTER INSERT ON action_schedules
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_action_schedules_update AFTER UPDATE OF app, action, cronexpr ON action_schedules
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_action_schedules_delete AFTER DELETE ON action_schedules
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_image_pins_insert AFTER INSERT ON image_pins
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_image_pins_update AFTER UPDATE OF app, reference ON image_pins
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_image_pins_delete AFTER DELETE ON image_pins
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_templates_insert AFTER INSERT ON templates
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_templates_update AFTER UPDATE ON templates
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_templates_delete AFTER DELETE ON templates
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_volumes_insert AFTER INSERT ON site_volumes
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_volumes_update AFTER UPDATE ON site_volumes
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_volumes_delete AFTER DELETE ON site_volumes
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_services_insert AFTER INSERT ON site_services
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_services_update AFTER UPDATE ON site_services
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_services_delete AFTER DELETE ON site_services
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_service_endpoints_insert AFTER INSERT ON site_service_endpoints
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_service_endpoints_update AFTER UPDATE ON site_service_endpoints
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_service_endpoints_delete AFTER DELETE ON site_service_endpoints
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_ingresses_insert AFTER INSERT ON site_ingresses
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_ingresses_update AFTER UPDATE OF name, hostname, description, source, discovered_provider, discovered_key, tls_provider ON site_ingresses
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_ingresses_delete AFTER DELETE ON site_ingresses
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_ingress_attachments_insert AFTER INSERT ON site_ingress_attachments
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_ingress_attachments_update AFTER UPDATE ON site_ingress_attachments
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_site_ingress_attachments_delete AFTER DELETE ON site_ingress_attachments
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_external_volume_mappings_insert AFTER INSERT ON external_volume_mappings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_external_volume_mappings_update AFTER UPDATE ON external_volume_mappings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_external_volume_mappings_delete AFTER DELETE ON external_volume_mappings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_external_service_mappings_insert AFTER INSERT ON external_service_mappings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_external_service_mappings_update AFTER UPDATE ON external_service_mappings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_external_service_mappings_delete AFTER DELETE ON external_service_mappings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_restart_settings_insert AFTER INSERT ON restart_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_restart_settings_update AFTER UPDATE OF threshold, window_secs ON restart_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_restart_settings_delete AFTER DELETE ON restart_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_canopy_dns_settings_insert AFTER INSERT ON canopy_dns_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_canopy_dns_settings_update AFTER UPDATE OF enabled, addresses ON canopy_dns_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_canopy_dns_settings_delete AFTER DELETE ON canopy_dns_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_policies_insert AFTER INSERT ON tls_policies
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_policies_update AFTER UPDATE ON tls_policies
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_policies_delete AFTER DELETE ON tls_policies
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_settings_insert AFTER INSERT ON tls_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_settings_update AFTER UPDATE OF contact_email, cert_profile ON tls_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_settings_delete AFTER DELETE ON tls_settings
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_dns_providers_insert AFTER INSERT ON tls_dns_providers
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_dns_providers_update AFTER UPDATE ON tls_dns_providers
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_dns_providers_delete AFTER DELETE ON tls_dns_providers
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_allowed_registries_insert AFTER INSERT ON allowed_registries
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_allowed_registries_update AFTER UPDATE ON allowed_registries
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_allowed_registries_delete AFTER DELETE ON allowed_registries
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_authorized_keys_insert AFTER INSERT ON authorized_keys
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_authorized_keys_update AFTER UPDATE ON authorized_keys
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_authorized_keys_delete AFTER DELETE ON authorized_keys
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_revoked_keys_insert AFTER INSERT ON revoked_keys
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_revoked_keys_update AFTER UPDATE ON revoked_keys
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_revoked_keys_delete AFTER DELETE ON revoked_keys
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_certificates_insert AFTER INSERT ON tls_certificates
WHEN NEW.origin IN ('manual', 'csr')
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_certificates_update AFTER UPDATE ON tls_certificates
WHEN OLD.origin IN ('manual', 'csr') OR NEW.origin IN ('manual', 'csr')
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_certificates_delete AFTER DELETE ON tls_certificates
WHEN OLD.origin IN ('manual', 'csr')
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_postgres_clusters_insert AFTER INSERT ON postgres_clusters
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_postgres_clusters_delete AFTER DELETE ON postgres_clusters
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;
