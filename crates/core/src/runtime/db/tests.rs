use super::*;

// spec: HIST#durability
#[test]
fn open_in_memory_succeeds() {
    Db::open_in_memory().expect("in-memory DB should open");
}

// spec: HIST#durability
#[test]
fn migrate_twice_is_idempotent() {
    let db = Db::open_in_memory().expect("open");
    // Running migrate again should not error
    db.migrate().expect("second migration should not error");
}

// spec: PRM#parameter-storage
#[test]
fn params_table_exists() {
    let db = Db::open_in_memory().expect("open");
    let count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='params'",
            [],
            |r| r.get(0),
        )
        .expect("query should succeed");
    assert_eq!(count, 1, "params table should exist after migration");
}

// spec: APPS#persistence
#[test]
fn registered_apps_table_exists() {
    let db = Db::open_in_memory().expect("open");
    let count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='registered_apps'",
            [],
            |r| r.get(0),
        )
        .expect("query should succeed");
    assert_eq!(
        count, 1,
        "registered_apps table should exist after migration"
    );
}

// spec: HIST#observations
// spec: HIST#autonomous-operations
// spec: HIST#action-calls
#[test]
fn all_tables_exist_after_migration() {
    let db = Db::open_in_memory().expect("open");

    let tables = [
        "migrations",
        "world_observations",
        "autonomous_operations",
        "action_log",
    ];
    for table in &tables {
        let count: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(count, 1, "table '{}' should exist", table);
    }
}

// spec: INFRA#file-permissions
#[cfg(unix)]
#[test]
fn open_creates_database_with_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("seedling.db");
    let _db = Db::open(&path).expect("open db");
    let mode = path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "db file should be 0600, got 0{mode:o}");
    for side in ["seedling.db-wal", "seedling.db-shm"] {
        let mode = dir
            .path()
            .join(side)
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "{side} should be 0600, got 0{mode:o}");
    }
}

// spec: INFRA#file-permissions
#[cfg(unix)]
#[test]
fn open_does_not_create_the_database_through_a_planted_symlink() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("seedling.db");
    let target = dir.path().join("elsewhere.db");
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(Db::open(&path).is_err());
    assert!(
        !target.exists(),
        "the database must not be created through the link"
    );
}

// spec: INFRA#file-permissions
#[cfg(unix)]
#[test]
fn open_rejects_database_with_group_readable_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("loose.db");
    // Pre-create the file with permissive mode so open() refuses.
    std::fs::write(&path, b"").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let err = match Db::open(&path) {
        Ok(_) => panic!("should refuse 0640 mode"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("insecure permissions"),
        "error should mention permissions: {msg}",
    );
}

// spec: INFRA#database
#[test]
fn open_in_memory_sets_busy_timeout() {
    let db = Db::open_in_memory().expect("open");
    // sqlite exposes the busy timeout via PRAGMA busy_timeout.
    let timeout_ms: i64 = db
        .conn
        .query_row("PRAGMA busy_timeout;", [], |r| r.get(0))
        .expect("pragma succeeds");
    assert!(
        timeout_ms >= 5000,
        "busy_timeout should be at least 5s, got {timeout_ms}ms",
    );
}

// spec: RCN#reconciliation-loop
#[test]
fn action_log_has_unique_constraint() {
    let db = Db::open_in_memory().expect("open");

    db.conn
        .execute(
            "INSERT INTO action_log
                 (recorded_at, operation_id, app, action_name, call_index,
                  call_kind, resources)
                 VALUES (1, 'op1', 'app', 'start', 0, 'Start', '[]')",
            [],
        )
        .expect("first insert");

    // Second insert with same (operation_id, call_index) should fail
    let result = db.conn.execute(
        "INSERT INTO action_log
             (recorded_at, operation_id, app, action_name, call_index,
              call_kind, resources)
             VALUES (2, 'op1', 'app', 'start', 0, 'Start', '[]')",
        [],
    );
    assert!(
        result.is_err(),
        "duplicate (operation_id, call_index) should be rejected"
    );
}

// spec: GEN#reconstruction
#[test]
fn reconstruction_reads_each_parameters_latest_change_through_an_index() {
    let db = Db::open_in_memory().unwrap();
    let plan: Vec<String> = db
        .conn
        .prepare(
            "EXPLAIN QUERY PLAN
             SELECT param_name, new_value, new_value_ciphertext
             FROM generation_params INDEXED BY generation_params_by_name
             WHERE app = ?1 AND generation <= ?2
             ORDER BY param_name ASC, generation DESC",
        )
        .unwrap()
        .query_map(rusqlite::params!["demo", 5], |r| r.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.contains("generation_params_by_name")),
        "{plan:?}"
    );
    assert!(
        !plan.iter().any(|step| step.contains("TEMP B-TREE")),
        "{plan:?}"
    );
}

// spec: BKP#outcome
// spec: BKP#starting-a-run
// The runs and back-offs of the runtime's own types carry over to being those
// of its sources, or an upgrade would forget the back-off in force.
#[test]
fn what_was_recorded_of_a_backup_type_carries_over_to_its_source() {
    use crate::runtime::backups::{OwnType, store};

    let db = Db::open_in_memory_before("20261226140428-backup-sources")
        .expect("open before the migration");
    db.conn
        .execute_batch(
            "INSERT INTO backup_types
                 (type, run_id, started_at, ended_at, trigger, outcome, error,
                  last_success_at, consecutive_failures, retry_after)
                 VALUES ('seedling-logs', 'run', '2026-01-02T00:00:00Z',
                         '2026-01-02T00:01:00Z', 'canopy', 'failure', 'no',
                         '2026-01-01T00:00:00Z', 3, '2026-01-02T00:05:00Z');",
        )
        .expect("seed the data");
    db.finish_migrations().expect("migrate to the latest");

    let record = store::load(&db, &OwnType::Logs.into()).unwrap();
    let last = record.last_run.expect("the run is still recorded");
    assert_eq!(
        (last.run_id.as_str(), last.error.as_deref()),
        ("run", Some("no"))
    );
    assert_eq!(record.consecutive_failures, 3);
    assert_eq!(record.retry_after, "2026-01-02T00:05:00Z".parse().ok());
    assert_eq!(record.last_success, "2026-01-01T00:00:00Z".parse().ok());
    let config = store::load(&db, &OwnType::Config.into()).unwrap();
    assert_eq!(config, store::SourceRecord::default());
}

// spec: SITE#attachments
#[test]
fn an_http2_attachment_becomes_an_http_one_and_the_older_of_two_on_a_port_is_kept() {
    let db = Db::open_in_memory_before("20261226152338-http2-attachments")
        .expect("open before the migration");
    db.conn
        .execute_batch(
            "INSERT INTO site_ingresses (name, hostname, source, tls_provider, created_at)
                 VALUES ('a', 'a.example', 'manual', 'none', '2026-01-01T00:00:00Z');
             INSERT INTO site_ingress_attachments
                 (site_ingress, port, protocol, target_kind, target_app, target_service, created_at)
                 VALUES
                 ('a', 1, 'http2', 'forward', 'app', 'alone', '2026-01-01T00:00:00Z'),
                 ('a', 2, 'http', 'forward', 'app', 'newer', '2026-01-02T00:00:00Z'),
                 ('a', 2, 'http2', 'forward', 'app', 'older', '2026-01-01T00:00:00Z'),
                 ('a', 3, 'http', 'forward', 'app', 'older', '2026-01-01T00:00:00Z'),
                 ('a', 3, 'http2', 'forward', 'app', 'newer', '2026-01-02T00:00:00Z'),
                 ('a', 4, 'http', 'forward', 'app', 'http', '2026-01-01T00:00:00Z'),
                 ('a', 4, 'http2', 'forward', 'app', 'http2', '2026-01-01T00:00:00Z'),
                 ('a', 4, 'udp', 'forward', 'app', 'udp', '2026-01-01T00:00:00Z');",
        )
        .expect("seed the data");
    db.finish_migrations().expect("migrate to the latest");

    let mut stmt = db
        .conn
        .prepare(
            "SELECT port, protocol, target_service FROM site_ingress_attachments
             ORDER BY port, protocol",
        )
        .unwrap();
    let rows: Vec<(u16, String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let rows: Vec<(u16, &str, &str)> = rows
        .iter()
        .map(|(port, protocol, service)| (*port, protocol.as_str(), service.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            (1, "http", "alone"),
            (2, "http", "older"),
            (3, "http", "older"),
            (4, "http", "http"),
            (4, "udp", "udp"),
        ]
    );
}

// spec: CHAIN#strategy-identifiers
#[test]
fn stored_policies_modes_and_positions_become_the_strategies_they_meant() {
    let db = Db::open_in_memory_before("20261227095503-tls-strategies")
        .expect("open before the migration");
    db.conn
        .execute_batch(
            "INSERT INTO site_ingresses (name, hostname, source, tls_provider, created_at)
                 VALUES
                 ('a', 'a.example', 'manual', 'acme', 't'),
                 ('b', 'b.example', 'manual', 'internal', 't'),
                 ('c', 'c.example', 'discovered', 'tailscale', 't'),
                 ('d', 'd.example', 'manual', 'none', 't');
             INSERT INTO tls_dns_providers (name, kind, config_ciphertext, created_at, updated_at)
                 VALUES ('first', 'route53', x'00', 10, 40), ('second', 'route53', x'00', 20, 20);
             INSERT INTO tls_policies (hostname, strategy, dns_provider, cert_id, updated_at)
                 VALUES
                 ('*', 'acme_dns', 'first', NULL, 10),
                 ('*.internal', 'acme_dns', 'first', NULL, 11),
                 ('API.example.com', 'acme_dns', 'second', NULL, 12),
                 ('api.example.com', 'canopy', NULL, NULL, 13),
                 ('portal.example.com', 'acme_dns', 'second', NULL, 14),
                 ('old.example.com', 'manual', NULL, 1, 15),
                 ('lan', 'acme_dns', 'first', NULL, 16),
                 ('10.0.0.1', 'acme_dns', 'first', NULL, 17),
                 ('db.INTERNAL', 'canopy', NULL, NULL, 18);
             INSERT INTO tls_chain_state (hostname, replacing_not_after, step, step_since, updated_at)
                 VALUES ('api.example.com', 90, 0, 5, 6), ('portal.example.com', 90, 1, 5, 6);",
        )
        .expect("seed the data");
    db.finish_migrations().expect("migrate to the latest");

    let pairs = |sql: &str| -> Vec<(String, String)> {
        let mut stmt = db.conn.prepare(sql).unwrap();
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let expect = |found: Vec<(String, String)>, wanted: &[(&str, &str)]| {
        let found: Vec<(&str, &str)> = found
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        assert_eq!(found, wanted);
    };
    expect(
        pairs("SELECT name, tls_provider FROM site_ingresses ORDER BY name"),
        &[
            ("a", "auto"),
            ("b", "internal"),
            ("c", "tailscale"),
            ("d", "none"),
        ],
    );
    expect(
        pairs(
            "SELECT hostname, strategy || ':' || coalesce(dns_provider, '')
             FROM tls_policies ORDER BY hostname",
        ),
        &[
            ("*.internal", "acme:first"),
            ("api.example.com", "canopy:"),
            ("portal.example.com", "acme:second"),
        ],
    );
    expect(
        pairs("SELECT hostname, strategy FROM tls_chain_state ORDER BY hostname"),
        &[
            ("api.example.com", "canopy"),
            ("portal.example.com", "http01"),
        ],
    );
}

// spec: CHAIN#strategy-identifiers
#[test]
fn a_catch_all_policy_an_operator_wrote_is_kept() {
    let db = Db::open_in_memory_before("20261227095503-tls-strategies")
        .expect("open before the migration");
    db.conn
        .execute_batch(
            "INSERT INTO tls_dns_providers (name, kind, config_ciphertext, created_at, updated_at)
                 VALUES ('first', 'route53', x'00', 10, 10);
             INSERT INTO tls_policies (hostname, strategy, dns_provider, cert_id, updated_at)
                 VALUES ('*', 'acme_dns', 'first', NULL, 11);",
        )
        .expect("seed the data");
    db.finish_migrations().expect("migrate to the latest");
    let strategy: String = db
        .conn
        .query_row(
            "SELECT strategy FROM tls_policies WHERE hostname = '*'",
            [],
            |r| r.get(0),
        )
        .expect("the policy is kept");
    assert_eq!(strategy, "acme");
}

fn change_seq(db: &Db) -> i64 {
    db.conn
        .query_row("SELECT change_seq FROM backup_config_state", [], |r| {
            r.get(0)
        })
        .expect("the change counter exists")
}

// spec: BKP#configuration-changes
#[test]
fn a_write_to_each_table_that_holds_configuration_marks_it_changed() {
    let db = Db::open_in_memory().expect("open");
    let writes = [
        "INSERT INTO registered_apps (name) VALUES ('a')",
        "INSERT INTO generations (app, generation, created_at, kind, bundle_hash)
         VALUES ('a', 1, 't', 'register', 'h')",
        "INSERT INTO params (app_name, param_name, value) VALUES ('a', 'p', 'v')",
        "INSERT INTO secret_params (app_name, param_name, ciphertext) VALUES ('a', 'p', x'00')",
        "INSERT INTO app_seeds (app_name, ciphertext) VALUES ('a', x'00')",
        "INSERT INTO app_priorities (app, priority, updated_at) VALUES ('a', 'normal', 't')",
        "INSERT INTO scaling_decisions (app, deployment, scale, updated_at)
         VALUES ('a', 'd', 1, 't')",
        "INSERT INTO stopped_resources (app, kind, name) VALUES ('a', 'deployment', 'd')",
        "INSERT INTO action_schedules (app, action, cronexpr) VALUES ('a', 'x', '* * * * *')",
        "INSERT INTO image_pins (app, reference, pinned_at) VALUES ('a', 'r', 0)",
        "INSERT INTO templates (name, created_at) VALUES ('t', 't')",
        "INSERT INTO site_volumes (name, kind, created_at) VALUES ('v', 'host_path', 't')",
        "INSERT INTO site_services (name, created_at) VALUES ('s', 't')",
        "INSERT INTO site_service_endpoints
            (site_service, service_port, protocol, remote_host, remote_port)
         VALUES ('s', 1, 'tcp', 'h', 2)",
        "INSERT INTO site_ingresses (name, hostname, source, tls_provider, created_at)
         VALUES ('i', 'h', 'manual', 'none', 't')",
        "INSERT INTO site_ingress_attachments
            (site_ingress, port, protocol, target_kind, created_at)
         VALUES ('i', 80, 'http', 'forward', 't')",
        "INSERT INTO external_volume_mappings (app, external_name, target_kind, target_volume)
         VALUES ('a', 'e', 'site', 'v')",
        "INSERT INTO external_service_mappings (app, external_name, target_kind, target_service)
         VALUES ('a', 'e', 'site', 's')",
        "INSERT INTO restart_settings (singleton, threshold) VALUES (1, 9)
         ON CONFLICT(singleton) DO UPDATE SET threshold = excluded.threshold",
        "INSERT INTO tls_policies (hostname, strategy, updated_at) VALUES ('h', 'canopy', 0)",
        "INSERT INTO tls_settings (singleton, contact_email) VALUES (1, 'a@b')
         ON CONFLICT(singleton) DO UPDATE SET contact_email = excluded.contact_email",
        "INSERT INTO tls_dns_providers (name, kind, config_ciphertext, created_at, updated_at)
         VALUES ('p', 'route53', x'00', 0, 0)",
        "INSERT INTO allowed_registries (registry) VALUES ('r')",
        "INSERT INTO authorized_keys (fingerprint, label, added_at) VALUES ('f', 'l', 0)",
        "INSERT INTO revoked_keys (fingerprint, revoked_at) VALUES ('f', 0)",
        "INSERT INTO tls_certificates
            (hostname, state, key_ciphertext, key_type, created_at, updated_at, origin)
         VALUES ('h', 'active', x'00', 'p256', 0, 0, 'manual')",
        "INSERT INTO tls_certificates
            (hostname, state, key_ciphertext, key_type, created_at, updated_at, origin)
         VALUES ('h', 'csr_pending', x'00', 'p256', 0, 0, 'csr')",
        "UPDATE params SET value = 'w' WHERE app_name = 'a'",
        "UPDATE registered_apps SET current_generation = 1 WHERE name = 'a'",
        "UPDATE site_ingresses SET hostname = 'g' WHERE name = 'i'",
        "UPDATE tls_certificates SET note = 'n' WHERE origin = 'manual'",
        "DELETE FROM params WHERE app_name = 'a'",
        "DELETE FROM tls_certificates WHERE origin = 'csr'",
    ];
    for write in writes {
        let before = change_seq(&db);
        db.conn
            .execute(write, [])
            .unwrap_or_else(|e| panic!("{write}: {e}"));
        assert!(change_seq(&db) > before, "not marked changed: {write}");
    }
}

// spec: BKP#configuration-changes
#[test]
fn a_write_to_runtime_state_leaves_configuration_unchanged() {
    let db = Db::open_in_memory().expect("open");
    db.conn
        .execute_batch(
            "INSERT INTO registered_apps (name) VALUES ('a');
             INSERT INTO action_schedules (app, action, cronexpr) VALUES ('a', 'x', '* * * * *');
             INSERT INTO site_ingresses (name, hostname, source, tls_provider, created_at)
                VALUES ('i', 'h', 'manual', 'none', 't');
             INSERT INTO tls_dns_providers (name, kind, config_ciphertext, created_at, updated_at)
                VALUES ('p', 'route53', x'00', 0, 0);
             INSERT INTO image_pins (app, reference, pinned_at) VALUES ('a', 'r', 0);",
        )
        .expect("seed configuration");
    let before = change_seq(&db);
    for write in [
        "UPDATE registered_apps SET installed = 1, uninstalling = 1, set_up = 1 WHERE name = 'a'",
        "UPDATE action_schedules SET last_fired_at = 't' WHERE app = 'a'",
        "UPDATE site_ingresses SET stale = 1 WHERE name = 'i'",
        "UPDATE tls_dns_providers SET zones = '[]', zones_read_at = 9 WHERE name = 'p'",
        "UPDATE image_pins SET expires_at = 9 WHERE app = 'a'",
        "UPDATE image_pins SET expires_at = NULL WHERE app = 'a'",
        "INSERT INTO resource_instances (id, app, kind, display_name, created_at)
         VALUES ('r', 'a', 'container', 'r', 0)",
        "INSERT INTO tls_certificates
            (hostname, state, key_ciphertext, key_type, created_at, updated_at, origin)
         VALUES ('h', 'active', x'00', 'p256', 0, 0, 'acme_dns')",
        "UPDATE tls_certificates SET note = 'n' WHERE origin = 'acme_dns'",
        "DELETE FROM tls_certificates WHERE origin = 'acme_dns'",
    ] {
        db.conn
            .execute(write, [])
            .unwrap_or_else(|e| panic!("{write}: {e}"));
    }
    crate::runtime::faults::file_once(
        &db,
        &crate::runtime::faults::FaultKey::new(
            &seedling_protocol::names::AppName::new_unchecked("a"),
            "kind",
            "",
        ),
        &crate::runtime::faults::FaultMeta::default(),
        "described",
    )
    .expect("file a fault");
    assert_eq!(change_seq(&db), before);
}

// spec: INFRA#database
// The data directory and the database path are each other's inverse, so a
// component reading the daemon's files from one finds what another wrote
// through the other.
#[test]
fn the_data_directory_and_the_database_path_are_inverses() {
    let data_dir = std::path::Path::new("/var/lib/seedling");
    let path = super::db_path(data_dir);
    assert_eq!(path, data_dir.join("seedling.db"));
    assert_eq!(super::data_dir_of(&path), data_dir);
}
