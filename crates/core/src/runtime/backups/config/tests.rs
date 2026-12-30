use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

use parking_lot::Mutex;

use serde_json::{Value, json};

use super::*;
use crate::{
    oi::test_support::{PARAMS_SCRIPT, TestOi},
    runtime::backups::store,
};

/// Every file under `dir`, by its path relative to it.
fn read_tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let name = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn json_at(tree: &BTreeMap<String, Vec<u8>>, path: &str) -> Value {
    serde_json::from_slice(
        tree.get(path)
            .unwrap_or_else(|| panic!("{path} is not in the snapshot")),
    )
    .unwrap()
}

/// Read the configuration and write it out, as a run does, answering the
/// change counter of the view it read.
fn export(oi: &TestOi) -> (Result<i64, ExportError>, tempfile::TempDir) {
    let dest = tempfile::tempdir().unwrap();
    let path = dest.path().to_path_buf();
    let result = oi.state.db.call(super::read).and_then(|export| {
        let change_seq = export.change_seq;
        export.write(&oi.state.cipher, &path)?;
        Ok(change_seq)
    });
    (result, dest)
}

fn exported(oi: &TestOi) -> BTreeMap<String, Vec<u8>> {
    let (result, dest) = export(oi);
    result.expect("the configuration exports");
    read_tree(dest.path())
}

fn sql(oi: &TestOi, statements: &'static str) {
    oi.state
        .db
        .call(move |db| db.conn.execute_batch(statements))
        .expect("the statements run");
}

fn oi_with_app() -> TestOi {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": PARAMS_SCRIPT }),
    )
    .expect("register app");
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "hello", "api-key": "Hoiho-Quarry-35" } }),
    )
    .expect("set params");
    oi
}

// spec: BKP#configuration-layout
#[test]
fn a_snapshot_has_its_format_and_a_folder_for_each_app_with_its_definition() {
    let oi = oi_with_app();
    let tree = exported(&oi);
    assert_eq!(tree["FORMAT"], b"seedling-config 1");

    let bundle = oi.state.db.call(|db| {
        let app = AppName::new("demo").unwrap();
        let generation = generations::current(db, &app).unwrap().unwrap();
        let (hash, _) = generations::definition_at(db, &app, generation).unwrap();
        generations::load_bundle(db, &hash).unwrap()
    });
    assert!(!bundle.files().is_empty());
    for (file, contents) in bundle.files() {
        assert_eq!(
            tree[&format!("apps/demo/definition/{file}")],
            contents.to_vec(),
            "{file}"
        );
    }
    let in_definition = tree
        .keys()
        .filter(|k| k.starts_with("apps/demo/definition/"))
        .count();
    assert_eq!(in_definition, bundle.files().len());
}

// spec: BKP#configuration-contents
// spec: SEC#app-seeds
#[test]
fn the_seed_is_the_apps_own_bytes() {
    let oi = oi_with_app();
    let tree = exported(&oi);
    let cipher = std::sync::Arc::clone(&oi.state.cipher);
    let seed = oi.state.db.call(move |db| {
        match crate::runtime::apps::seeds::load_app_seed(
            db,
            &cipher,
            &AppName::new("demo").unwrap(),
        )
        .unwrap()
        {
            crate::runtime::seeds::AppSeed::Ready(seed) => *seed.expose(),
            crate::runtime::seeds::AppSeed::Unreadable(why) => panic!("{why}"),
        }
    });
    assert_eq!(tree["apps/demo/seed"].len(), 32);
    assert_eq!(tree["apps/demo/seed"], seed.to_vec());
}

// spec: BKP#configuration-secrets
#[test]
fn secrets_are_in_plain_form_and_nothing_is_under_the_secret_key() {
    let oi = oi_with_app();
    let tree = exported(&oi);
    assert_eq!(
        json_at(&tree, "apps/demo/secret-params.json"),
        json!({ "api-key": "Hoiho-Quarry-35" })
    );
    assert_eq!(
        json_at(&tree, "apps/demo/params.json"),
        json!({ "greeting": "hello" })
    );

    let ciphertexts: Vec<Vec<u8>> = oi.state.db.call(|db| {
        let mut found = Vec::new();
        for (table, column) in [("secret_params", "ciphertext"), ("app_seeds", "ciphertext")] {
            let mut stmt = db
                .conn
                .prepare(&format!("SELECT {column} FROM {table}"))
                .unwrap();
            found.extend(
                stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))
                    .unwrap()
                    .map(Result::unwrap),
            );
        }
        found
    });
    assert!(!ciphertexts.is_empty());
    let key = [42u8; 32];
    for (path, contents) in &tree {
        for ciphertext in &ciphertexts {
            assert!(
                !contents
                    .windows(ciphertext.len())
                    .any(|w| w == ciphertext.as_slice()),
                "{path} holds a value encrypted under the secret key"
            );
        }
        assert!(
            !contents.windows(key.len()).any(|w| w == key),
            "{path} holds the secret key"
        );
    }
}

// spec: BKP#configuration-contents
#[test]
fn an_apps_provenance_and_operator_settings_are_each_in_its_folder() {
    let oi = oi_with_app();
    sql(
        &oi,
        "INSERT INTO app_priorities (app, priority, updated_at) VALUES ('demo', 'high', 't');
         INSERT INTO scaling_decisions (app, deployment, scale, updated_at) VALUES ('demo', 'web', 3, 't');
         INSERT INTO stopped_resources (app, kind, name) VALUES ('demo', 'deployment', 'web');
         INSERT INTO action_schedules (app, action, cronexpr) VALUES ('demo', 'nightly', '0 3 * * *');
         INSERT INTO image_pins (app, reference, pinned_at) VALUES ('demo', 'docker.io/library/nginx:1.29', 7);",
    );
    let tree = exported(&oi);
    let provenance = json_at(&tree, "apps/demo/provenance.json");
    assert!(provenance["content_hash"].is_string(), "{provenance}");

    let settings = json_at(&tree, "apps/demo/settings.json");
    assert_eq!(settings["priority"], "high");
    assert_eq!(
        settings["scale"],
        json!([{ "deployment": "web", "scale": 3 }])
    );
    assert_eq!(
        settings["stopped"],
        json!([{ "kind": "deployment", "name": "web" }])
    );
    assert_eq!(
        settings["schedules"],
        json!([{ "action": "nightly", "cronexpr": "0 3 * * *" }])
    );
    assert_eq!(
        settings["image_pins"],
        json!([{ "reference": "docker.io/library/nginx:1.29", "pinned_at": 7 }])
    );
}

// spec: BKP#configuration-contents
#[test]
fn the_hosts_own_configuration_is_under_host() {
    let oi = oi_with_app();
    let route53 = oi
        .state
        .cipher
        .encrypt(&secrecy::SecretString::new(
            r#"{"access_key_id":"AKIA-TEST","secret_access_key":"shh"}"#.into(),
        ))
        .unwrap();
    oi.state
        .db
        .call(move |db| {
            db.conn.execute_batch(
                "INSERT INTO site_volumes (name, kind, host_path, created_at) VALUES ('data', 'host_path', '/srv', 't');
                 INSERT INTO site_services (name, created_at) VALUES ('mail', 't');
                 INSERT INTO site_service_endpoints (site_service, service_port, protocol, remote_host, remote_port)
                    VALUES ('mail', 25, 'tcp', 'smtp.example', 587);
                 INSERT INTO site_ingresses (name, hostname, source, tls_provider, created_at)
                    VALUES ('front', 'example.test', 'manual', 'none', 't');
                 INSERT INTO site_ingress_attachments (site_ingress, port, protocol, target_kind, target_app, target_service, created_at)
                    VALUES ('front', 443, 'http', 'forward', 'demo', 'web', 't');
                 INSERT INTO external_volume_mappings (app, external_name, target_kind, target_volume)
                    VALUES ('demo', 'shared', 'site', 'data');
                 INSERT INTO external_service_mappings (app, external_name, target_kind, target_service)
                    VALUES ('demo', 'mail', 'site', 'mail');
                 INSERT INTO tls_policies (hostname, strategy, updated_at) VALUES ('example.test', 'canopy', 0);
                 INSERT INTO tls_settings (singleton, contact_email) VALUES (1, 'ops@example.test')
                    ON CONFLICT(singleton) DO UPDATE SET contact_email = excluded.contact_email;
                 INSERT INTO allowed_registries (registry) VALUES ('registry.example.test');
                 INSERT INTO authorized_keys (fingerprint, label, added_at) VALUES ('fp1', 'felix', 1);
                 INSERT INTO revoked_keys (fingerprint, revoked_at) VALUES ('fp0', 2);
                 UPDATE restart_settings SET threshold = 9;
                 INSERT INTO canopy_dns_settings (singleton, enabled, addresses, updated_at)
                    VALUES (1, 1, '[\"203.0.113.7\",\"2001:db8::7\"]', '2026-12-01T00:00:00Z');
                 UPDATE mesh_settings SET description = 'Clinic', names = '[\"clinic.example\"]',
                    relays = 0, relay_limit = 10000000;
                 INSERT INTO mesh_peer_addresses (node_id, addresses) VALUES ('n1', '[\"203.0.113.9\"]');
                 INSERT INTO site_service_endpoints
                    (site_service, service_port, protocol, remote_host, remote_port, node_id)
                    VALUES ('mail', 26, 'tcp', 'a-b-c-d.mesh.internal', 25, 'n2');
                 INSERT INTO mesh_services
                    (name, port, protocol, tags, target_app, target_service, target_port, access, nodes, compression)
                    VALUES ('sync', 8080, 'tcp', '[\"tamanu\"]', 'demo', 'web', 80, 'nodes', '[\"n1\"]', 1);",
            )?;
            db.conn.execute(
                "INSERT INTO tls_dns_providers (name, kind, config_ciphertext, created_at, updated_at)
                 VALUES ('aws', 'route53', ?1, 1, 2)",
                [route53],
            )?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
    // spec: TPL#creation
    oi.call(
        "/templates/create",
        json!({ "name": "starter", "body": "1;" }),
    )
    .expect("create a template");

    let tree = exported(&oi);
    assert_eq!(
        json_at(&tree, "host/site-volumes.json")[0]["host_path"],
        "/srv"
    );
    assert_eq!(
        json_at(&tree, "host/site-services.json")[0]["endpoints"][0]["remote_host"],
        "smtp.example"
    );
    assert_eq!(
        json_at(&tree, "host/site-services.json")[0]["endpoints"][1]["node_id"],
        "n2"
    );
    let ingress = &json_at(&tree, "host/site-ingresses.json")[0];
    assert_eq!(ingress["hostname"], "example.test");
    assert_eq!(ingress["attachments"][0]["target_service"], "web");
    let mappings = json_at(&tree, "host/external-mappings.json");
    assert_eq!(mappings["volumes"][0]["target_volume"], "data");
    assert_eq!(mappings["services"][0]["target_service"], "mail");
    assert_eq!(
        json_at(&tree, "host/tls/policies.json")[0]["strategy"],
        "canopy"
    );
    // The whole of what is kept of the mesh, none of which is a secret.
    assert_eq!(
        json_at(&tree, "host/mesh.json"),
        json!({
            "description": "Clinic",
            "names": ["clinic.example"],
            "peer_addresses": {"n1": ["203.0.113.9"]},
            "relaying": {"enabled": false, "limit": 10_000_000},
            "exposed_services": [{
                "name": "sync",
                "port": 8080,
                "protocol": "tcp",
                "tags": ["tamanu"],
                "target": {"kind": "app", "app": "demo", "service": "web"},
                "target_port": 80,
                "access": "nodes",
                "nodes": ["n1"],
                "compression": true,
            }],
        })
    );
    assert_eq!(
        json_at(&tree, "host/tls/settings.json")[0]["contact_email"],
        "ops@example.test"
    );
    assert_eq!(
        json_at(&tree, "host/tls/dns-providers.json")[0]["config"]["secret_access_key"],
        "shh"
    );
    assert!(
        json_at(&tree, "host/registries.json")
            .as_array()
            .unwrap()
            .contains(&json!("registry.example.test"))
    );
    let keys = json_at(&tree, "host/keys.json");
    assert_eq!(keys["authorized"][0]["label"], "felix");
    assert_eq!(keys["revoked"][0]["fingerprint"], "fp0");
    assert_eq!(
        json_at(&tree, "host/restart-settings.json")[0]["threshold"],
        9
    );
    let dns = json_at(&tree, "host/canopy-dns.json");
    assert_eq!(dns["enabled"], true);
    assert_eq!(dns["addresses"], json!(["203.0.113.7", "2001:db8::7"]));
    assert!(tree.contains_key("host/templates/starter/template.json"));
    assert!(
        tree.keys()
            .any(|k| k.starts_with("host/templates/starter/definition/"))
    );
}

// spec: BKP#configuration-contents
#[test]
fn operator_supplied_certificates_and_requests_carry_their_keys_as_pem() {
    let oi = oi_with_app();
    let key = |pem: &str| {
        oi.state
            .cipher
            .encrypt(&secrecy::SecretString::new(pem.to_owned().into()))
            .unwrap()
    };
    let (manual_key, csr_key, acme_key) = (key("MANUAL KEY"), key("CSR KEY"), key("ACME KEY"));
    oi.state
        .db
        .call(move |db| {
            for (origin, state, cert, csr, key, renews) in [
                ("manual", "active", Some("MANUAL CERT"), None, manual_key, None),
                ("csr", "csr_pending", None, Some("CSR PEM"), csr_key, Some(1)),
                ("acme_dns", "active", Some("ACME CERT"), None, acme_key, None),
            ] {
                db.conn.execute(
                    "INSERT INTO tls_certificates
                        (hostname, state, key_ciphertext, key_type, created_at, updated_at, origin, cert_pem, csr_pem, renews)
                     VALUES ('example.test', ?1, ?2, 'p256', 0, 0, ?3, ?4, ?5, ?6)",
                    rusqlite::params![state, key, origin, cert, csr, renews],
                )?;
            }
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

    let tree = exported(&oi);
    let certificates: Vec<_> = tree
        .keys()
        .filter(|k| k.starts_with("host/tls/certificates/"))
        .collect();
    assert_eq!(tree["host/tls/certificates/1/key.pem"], b"MANUAL KEY");
    assert_eq!(tree["host/tls/certificates/1/cert.pem"], b"MANUAL CERT");
    assert_eq!(tree["host/tls/certificates/2/key.pem"], b"CSR KEY");
    assert_eq!(tree["host/tls/certificates/2/csr.pem"], b"CSR PEM");
    assert_eq!(
        json_at(&tree, "host/tls/certificates/1/certificate.json")["origin"],
        "manual"
    );
    assert_eq!(
        json_at(&tree, "host/tls/certificates/2/certificate.json")["renews"],
        1,
        "a renewal request names the certificate it renews"
    );
    assert!(
        !certificates.iter().any(|k| k.contains("/3/")),
        "a certificate the runtime obtained is not configuration: {certificates:?}"
    );
}

// spec: BKP#configuration-contents
#[test]
fn nothing_the_runtime_derives_or_observes_is_in_the_snapshot() {
    let oi = oi_with_app();
    oi.call("/apps/install", json!({ "app": "demo" })).ok();
    let tree = exported(&oi);
    for path in tree.keys() {
        assert!(
            path == "FORMAT" || path.starts_with("apps/demo/") || path.starts_with("host/"),
            "{path}"
        );
    }
    let app_files: std::collections::BTreeSet<_> = tree
        .keys()
        .filter_map(|k| k.strip_prefix("apps/demo/"))
        .filter(|k| !k.starts_with("definition/"))
        .collect();
    assert_eq!(
        app_files.into_iter().collect::<Vec<_>>(),
        [
            "params.json",
            "provenance.json",
            "secret-params.json",
            "seed",
            "settings.json"
        ]
    );
    for path in tree.keys() {
        for runtime_state in [
            "registration",
            "generation",
            "gate",
            "acme-account",
            "instance",
            "fault",
            "observation",
        ] {
            assert!(!path.contains(runtime_state), "{path}");
        }
    }
}

// spec: BKP#configuration-consistency
#[test]
fn the_export_reads_without_changing_configuration_and_names_what_it_read() {
    let oi = oi_with_app();
    let before = oi.state.db.call(|db| store::config_state(db).unwrap());
    let (result, _dest) = export(&oi);
    let after = oi.state.db.call(|db| store::config_state(db).unwrap());
    assert_eq!(before, after, "reading configuration changes none");
    assert_eq!(result.unwrap(), before.change_seq);
}

// spec: BKP#configuration-changes
// spec: BKP#configuration-contents
/// The tables whose writes count as a change to the configuration are the
/// tables a snapshot reads: a table on one side alone is a change no run backs
/// up, or a part of the snapshot whose changes never start a run.
#[test]
fn the_tables_a_snapshot_reads_are_the_tables_whose_changes_start_one() {
    let (_dir, db, reads) = snapshot_reads();
    let triggered: BTreeSet<String> = {
        let mut stmt = db
            .conn
            .prepare(
                "SELECT DISTINCT tbl_name FROM sqlite_master
                 WHERE type = 'trigger' AND name GLOB 'backup_config_*'",
            )
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let mut read: BTreeSet<String> = reads.into_keys().collect();
    // The change counter the snapshot records is read alongside.
    read.remove("backup_config_state");
    // A bundle is stored once under its hash and never changed: what changes
    // is which bundle an app's generation names, and generations are watched.
    read.remove("definition_bundles");
    assert_eq!(read, triggered);
}

// spec: BKP#configuration-contents
#[test]
fn a_snapshot_reads_every_column_of_the_tables_it_reads() {
    let (_dir, db, mut reads) = snapshot_reads();
    // The change counter the snapshot records is read alongside.
    reads.remove("backup_config_state");
    // What the runtime has done or observed, which a rebuilt host derives
    // again, and when records were written, which is not something an
    // operator asked for.
    let not_configuration: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("action_schedules", &["last_fired_at"][..]),
        ("app_priorities", &["updated_at"]),
        ("generations", &["created_at"]),
        // Only pin reconciliation sets an expiry, and it sets one again.
        ("image_pins", &["expires_at"]),
        (
            "registered_apps",
            &["install_seq", "installed", "set_up", "uninstalling"],
        ),
        ("scaling_decisions", &["updated_at"]),
        ("site_ingresses", &["stale"]),
        // Of certificates the runtime obtained, which are not snapshotted.
        (
            "tls_certificates",
            &[
                "acme_account_id",
                "ari_next_poll_at",
                "ari_polled_at",
                "ari_window_end",
                "ari_window_start",
            ],
        ),
        // A snapshot reads only which registered apps are Postgres clusters',
        // to leave them out of the apps; the clusters themselves are not yet
        // in the snapshot.
        (
            "postgres_clusters",
            &[
                "base_image",
                "budget_weight",
                "created_at",
                "extension_images",
                "gid",
                "major",
                "uid",
                "version",
            ],
        ),
        // The key of a table holding one row.
        ("restart_settings", &["singleton"]),
        ("canopy_dns_settings", &["singleton"]),
        ("mesh_settings", &["singleton"]),
        ("tls_settings", &["singleton"]),
    ]);
    let mut unread = BTreeMap::new();
    for (table, read) in &reads {
        let mut stmt = db
            .conn
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .unwrap();
        let columns: BTreeSet<String> = stmt
            .query_map([table], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let skipped = not_configuration
            .get(table.as_str())
            .copied()
            .unwrap_or_default();
        let missing: BTreeSet<String> = columns
            .difference(read)
            .filter(|c| !skipped.contains(&c.as_str()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            unread.insert(table.clone(), missing);
        }
    }
    assert_eq!(unread, BTreeMap::new());
}

/// The columns a snapshot of a configuration holding a row in every table
/// reads, by table, with the copy of the database it read them from.
fn snapshot_reads() -> (tempfile::TempDir, Db, BTreeMap<String, BTreeSet<String>>) {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    let oi = oi_with_app();
    // A row in each table that is read once for each row of another.
    sql(
        &oi,
        "INSERT INTO site_services (name, created_at) VALUES ('mail', 't');
         INSERT INTO site_service_endpoints (site_service, service_port, protocol, remote_host, remote_port)
            VALUES ('mail', 25, 'tcp', 'smtp.example', 587);
         INSERT INTO site_ingresses (name, hostname, source, tls_provider, created_at)
            VALUES ('front', 'example.test', 'manual', 'none', 't');
         INSERT INTO canopy_dns_settings (singleton, enabled, addresses, updated_at)
            VALUES (1, 0, '[]', 't');",
    );
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("copy.db");
    let path = copy.to_string_lossy().into_owned();
    oi.state
        .db
        .call(move |db| db.conn.execute("VACUUM INTO ?1", [path]))
        .unwrap();

    let mut conn = rusqlite::Connection::open(&copy).unwrap();
    let reads = Arc::new(Mutex::new(BTreeMap::<String, BTreeSet<String>>::new()));
    conn.authorizer(Some({
        let reads = Arc::clone(&reads);
        move |ctx: AuthContext<'_>| {
            if let AuthAction::Read {
                table_name,
                column_name,
            } = ctx.action
            {
                reads
                    .lock()
                    .entry(table_name.to_owned())
                    .or_default()
                    .insert(column_name.to_owned());
            }
            Authorization::Allow
        }
    }))
    .unwrap();
    let mut db = Db { conn };
    super::read(&db).unwrap();
    db.conn
        .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
        .unwrap();
    let reads = std::mem::take(&mut *reads.lock());
    (dir, db, reads)
}

// spec: BKP#configuration-consistency
#[test]
fn a_secret_that_cannot_be_decrypted_fails_the_export_naming_it() {
    let oi = oi_with_app();
    sql(
        &oi,
        "UPDATE secret_params SET ciphertext = x'00010203' WHERE param_name = 'api-key'",
    );
    let (result, _dest) = export(&oi);
    let error = result.expect_err("the export fails").to_string();
    assert!(
        error.contains("demo") && error.contains("api-key"),
        "{error}"
    );
}

// spec: BKP#configuration-consistency
#[test]
fn a_seed_that_cannot_be_read_fails_the_export_naming_it() {
    let oi = oi_with_app();
    sql(
        &oi,
        "UPDATE app_seeds SET ciphertext = x'00' WHERE app_name = 'demo'",
    );
    let error = export(&oi).0.expect_err("the export fails").to_string();
    assert!(error.contains("demo") && error.contains("seed"), "{error}");

    sql(&oi, "DELETE FROM app_seeds");
    let error = export(&oi).0.expect_err("the export fails").to_string();
    assert!(error.contains("demo") && error.contains("seed"), "{error}");
}

// spec: BKP#configuration-secrets
#[cfg(unix)]
#[test]
fn staged_files_are_readable_by_their_owner_alone() {
    use std::os::unix::fs::PermissionsExt;
    let oi = oi_with_app();
    let (result, dest) = export(&oi);
    result.unwrap();
    fn modes(dir: &Path, out: &mut Vec<(std::path::PathBuf, u32)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let mode = path.metadata().unwrap().permissions().mode() & 0o777;
            out.push((path.clone(), mode));
            if path.is_dir() {
                modes(&path, out);
            }
        }
    }
    let mut all = Vec::new();
    modes(dest.path(), &mut all);
    assert!(!all.is_empty());
    for (path, mode) in all {
        let allowed = if path.is_dir() { 0o700 } else { 0o600 };
        assert_eq!(mode, allowed, "{}", path.display());
    }
}

// spec: PGCL#clusters
#[test]
fn a_postgres_cluster_is_not_exported_as_an_app() {
    let oi = oi_with_app();
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie" }),
    )
    .expect("the cluster is created");
    let tree = exported(&oi);
    assert!(tree.keys().any(|k| k.starts_with("apps/demo/")));
    assert!(
        !tree.keys().any(|k| k.contains("postgres")),
        "{:?}",
        tree.keys()
    );
}
