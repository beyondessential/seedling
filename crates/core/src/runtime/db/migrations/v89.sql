-- What Seedling's own backups track of themselves: the latest run of each own
-- backup type, the reports of runs that Canopy has not yet heard of, and
-- whether the configuration has changed since a `seedling-config` run last
-- succeeded.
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

-- Final reports Canopy could not be told of, to be sent in the order they were
-- made, each under its run's own identifier.
CREATE TABLE backup_unsent_reports (
    seq    INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT    NOT NULL UNIQUE,
    report TEXT    NOT NULL
);

-- One row. `change_seq` rises with every write to configuration; a successful
-- `seedling-config` run records the value it read as `synced_seq`, and the
-- registration it ran under as `synced_registration`. Configuration is changed
-- while the two differ, or while the registration held is not the one a run
-- last succeeded under.
CREATE TABLE backup_config_state (
    singleton           INTEGER PRIMARY KEY DEFAULT 1 CHECK (singleton = 1),
    change_seq          INTEGER NOT NULL DEFAULT 0,
    synced_seq          INTEGER NOT NULL DEFAULT 0,
    synced_registration TEXT
);
INSERT INTO backup_config_state (singleton) VALUES (1);

-- Every table that holds configuration marks it changed on any write that
-- changes it, in the writer's own transaction. A table that also takes
-- runtime-only writes names the columns configuration lives in.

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

-- Only the certificates an operator supplied, and the signing requests an
-- operator is waiting on, are configuration; the rest are obtained again.
CREATE TRIGGER backup_config_tls_certificates_insert AFTER INSERT ON tls_certificates
WHEN NEW.origin IN ('manual', 'csr')
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_certificates_update AFTER UPDATE ON tls_certificates
WHEN OLD.origin IN ('manual', 'csr') OR NEW.origin IN ('manual', 'csr')
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;

CREATE TRIGGER backup_config_tls_certificates_delete AFTER DELETE ON tls_certificates
WHEN OLD.origin IN ('manual', 'csr')
BEGIN UPDATE backup_config_state SET change_seq = change_seq + 1; END;
