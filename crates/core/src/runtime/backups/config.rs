//! The host's configuration, written out as a directory tree for kopia.
//!
//! The tree is the layout the `seedling-config` snapshot has: a `FORMAT` file,
//! a folder for each registered app, and a `host/` folder. Everything is read
//! in one transaction, so what is written is one consistent view of the
//! configuration, and secret values, seeds and keys are written decrypted,
//! protected by the repository's own encryption and not by the host's secret
//! key. Nothing is written until everything has been read, and a part that
//! cannot be read or decrypted fails the export, naming it.

use std::path::{Component, Path, PathBuf};

use rusqlite::{OptionalExtension as _, types::ValueRef};
use seedling_protocol::names::{AppName, POSTGRES_CLUSTER_KEY_PREFIX};
use serde_json::{Map, Value, json};

use crate::runtime::{
    db::Db,
    generations, mesh,
    private_files::{create_private_dir_all, write_private_file},
    secrets::Cipher,
    templates,
};

// spec: BKP#configuration-layout
/// The text `FORMAT` holds.
pub const FORMAT: &str = "seedling-config 1";

/// Why the configuration could not be exported, naming the part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportError(pub String);

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ExportError {}

/// The configuration as one consistent view of the database held it, ready to
/// be written out.
pub struct Export {
    tree: Tree,
    /// The value of the configuration change counter in the view this was read
    /// from, which a successful run records as backed up.
    pub change_seq: i64,
}

/// The tree under construction.
#[derive(Default)]
struct Tree(Vec<(PathBuf, Contents)>);

/// What a file of the tree holds.
enum Contents {
    Plain(Vec<u8>),
    /// Made from what was read once the read is over, by decrypting it: only
    /// the read is on the database thread.
    Sealed(Box<Open>),
}

/// How a sealed file's contents are made from what was read.
type Open = dyn FnOnce(&Cipher) -> Result<Vec<u8>, ExportError> + Send;

impl Tree {
    fn bytes(&mut self, path: impl Into<PathBuf>, contents: impl Into<Vec<u8>>) {
        self.0.push((path.into(), Contents::Plain(contents.into())));
    }

    fn json(&mut self, path: impl Into<PathBuf>, value: &Value) {
        self.bytes(path, json_bytes(value));
    }

    fn sealed(
        &mut self,
        path: impl Into<PathBuf>,
        open: impl FnOnce(&Cipher) -> Result<Vec<u8>, ExportError> + Send + 'static,
    ) {
        self.0.push((path.into(), Contents::Sealed(Box::new(open))));
    }
}

fn json_bytes(value: &Value) -> Vec<u8> {
    let mut text = serde_json::to_vec_pretty(value).expect("a JSON value serialises");
    text.push(b'\n');
    text
}

fn part<T, E: std::fmt::Display>(
    what: impl AsRef<str>,
    result: Result<T, E>,
) -> Result<T, ExportError> {
    result.map_err(|e| ExportError(format!("{}: {e}", what.as_ref())))
}

/// Rows of `sql` as JSON objects keyed by column name. A column holding a
/// blob is an error: those are read, and decrypted, by name.
fn rows(
    db: &Db,
    what: &str,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Map<String, Value>>, ExportError> {
    let mut stmt = part(what, db.conn.prepare(sql))?;
    let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let mut out = Vec::new();
    let mut cursor = part(what, stmt.query(params))?;
    while let Some(row) = part(what, cursor.next())? {
        let mut object = Map::new();
        for (i, name) in names.iter().enumerate() {
            let value = match part(what, row.get_ref(i))? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => json!(n),
                ValueRef::Real(n) => json!(n),
                ValueRef::Text(t) => Value::String(part(what, std::str::from_utf8(t))?.to_owned()),
                ValueRef::Blob(_) => {
                    return Err(ExportError(format!("{what}: column {name} holds a blob")));
                }
            };
            object.insert(name.clone(), value);
        }
        out.push(object);
    }
    Ok(out)
}

fn array(rows: Vec<Map<String, Value>>) -> Value {
    Value::Array(rows.into_iter().map(Value::Object).collect())
}

fn blob(
    db: &Db,
    what: &str,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Vec<u8>>, ExportError> {
    let mut stmt = part(what, db.conn.prepare(sql))?;
    let rows = part(what, stmt.query_map(params, |r| r.get::<_, Vec<u8>>(0)))?;
    part(what, rows.collect::<rusqlite::Result<Vec<_>>>())
}

fn decrypt_text(cipher: &Cipher, what: &str, ciphertext: &[u8]) -> Result<String, ExportError> {
    use secrecy::ExposeSecret as _;
    let plain = part(
        format!("{what} cannot be decrypted"),
        cipher.decrypt(ciphertext),
    )?;
    Ok(plain.expose_secret().to_owned())
}

/// A path inside the tree, from a name that must be one component.
fn component(what: &str, name: &str) -> Result<PathBuf, ExportError> {
    let path = Path::new(name);
    let mut parts = path.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Ok(path.to_path_buf()),
        _ => Err(ExportError(format!(
            "{what} {name:?} is not a name that can be a folder"
        ))),
    }
}

/// A file of a definition bundle, which may be in a folder of the bundle's.
fn bundle_path(what: &str, name: &str) -> Result<PathBuf, ExportError> {
    let path = Path::new(name);
    if path.components().all(|c| matches!(c, Component::Normal(_))) && !name.is_empty() {
        Ok(path.to_path_buf())
    } else {
        Err(ExportError(format!(
            "{what}: the bundle holds a file named {name:?}"
        )))
    }
}

// spec: BKP#configuration-contents
// spec: BKP#configuration-secrets
// spec: BKP#configuration-consistency
// spec: BKP#configuration-layout
/// Read the configuration from one consistent view of the database. Nothing
/// is decrypted or written here: that is done by [`Export::write`], off the one
/// thread the database is read on.
pub fn read(db: &Db) -> Result<Export, ExportError> {
    let tx = part(
        "the configuration cannot be read",
        db.conn.unchecked_transaction(),
    )?;
    let change_seq: i64 = part(
        "the configuration change counter cannot be read",
        db.conn
            .query_row("SELECT change_seq FROM backup_config_state", [], |r| {
                r.get(0)
            }),
    )?;
    let mut tree = Tree::default();
    tree.bytes("FORMAT", FORMAT);
    apps(db, &mut tree)?;
    host(db, &mut tree)?;
    // Nothing has been changed; the transaction only held the view.
    part("the configuration cannot be read", tx.rollback())?;
    Ok(Export { tree, change_seq })
}

impl Export {
    // spec: BKP#configuration-layout
    // spec: BKP#configuration-secrets
    /// Write the configuration into `dest`, which must be an empty folder,
    /// decrypting each file as it is written. A file that cannot be decrypted
    /// stops the export part-way, leaving what was written for the caller to
    /// remove.
    pub fn write(self, cipher: &Cipher, dest: &Path) -> Result<(), ExportError> {
        for (path, contents) in self.tree.0 {
            let contents = match contents {
                Contents::Plain(bytes) => bytes,
                Contents::Sealed(open) => open(cipher)?,
            };
            let target = dest.join(&path);
            if let Some(parent) = target.parent() {
                part(
                    format!("{}", parent.display()),
                    create_private_dir_all(parent),
                )?;
            }
            part(
                format!("{}", target.display()),
                write_private_file(&target, &contents),
            )?;
        }
        Ok(())
    }
}

fn apps(db: &Db, tree: &mut Tree) -> Result<(), ExportError> {
    let names = rows(
        db,
        "the registered apps",
        // spec: PGCL#clusters
        // A Postgres cluster's workloads are registered under its key, and
        // are not an app.
        &format!(
            "SELECT name FROM registered_apps \
             WHERE name NOT IN (SELECT '{POSTGRES_CLUSTER_KEY_PREFIX}' || name FROM postgres_clusters) \
             ORDER BY name"
        ),
        &[],
    )?;
    for row in names {
        let name = row["name"].as_str().expect("a name is text").to_owned();
        let app = part(format!("app {name:?}"), AppName::new(&name))?;
        let dir = Path::new("apps").join(component("app", &name)?);
        let at = format!("app {name}");

        let generation = part(&at, generations::current(db, &app))?
            .ok_or_else(|| ExportError(format!("{at}: it has no current generation")))?;
        let (hash, source) = part(
            format!("{at}: its definition"),
            generations::definition_at(db, &app, generation),
        )?;
        let bundle = part(
            format!("{at}: its definition"),
            generations::load_bundle(db, &hash),
        )?;
        for (file, contents) in bundle.files() {
            tree.bytes(
                dir.join("definition").join(bundle_path(&at, file)?),
                contents.to_vec(),
            );
        }
        tree.json(dir.join("provenance.json"), &source.to_json(&bundle));

        let params = rows(
            db,
            &format!("{at}: its parameters"),
            "SELECT param_name, value FROM params WHERE app_name = ?1 ORDER BY param_name",
            &[&name],
        )?;
        let params: Map<String, Value> = params
            .into_iter()
            .map(|r| {
                (
                    r["param_name"].as_str().unwrap().to_owned(),
                    r["value"].clone(),
                )
            })
            .collect();
        tree.json(dir.join("params.json"), &Value::Object(params));

        let secret_rows = {
            let mut stmt = part(
                format!("{at}: its secret parameters"),
                db.conn.prepare("SELECT param_name, ciphertext FROM secret_params WHERE app_name = ?1 ORDER BY param_name"),
            )?;
            let rows = part(
                format!("{at}: its secret parameters"),
                stmt.query_map([&name], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                }),
            )?;
            part(
                format!("{at}: its secret parameters"),
                rows.collect::<rusqlite::Result<Vec<_>>>(),
            )?
        };
        tree.sealed(dir.join("secret-params.json"), {
            let at = at.clone();
            move |cipher| {
                let mut secrets = Map::new();
                for (param, ciphertext) in secret_rows {
                    let value = decrypt_text(
                        cipher,
                        &format!("{at}: secret parameter {param:?}"),
                        &ciphertext,
                    )?;
                    secrets.insert(param, Value::String(value));
                }
                Ok(json_bytes(&Value::Object(secrets)))
            }
        });

        let seeds = blob(
            db,
            &format!("{at}: its seed"),
            "SELECT ciphertext FROM app_seeds WHERE app_name = ?1",
            &[&name],
        )?;
        let Ok([seed]) = <[Vec<u8>; 1]>::try_from(seeds) else {
            return Err(ExportError(format!("{at}: its seed is not recorded")));
        };
        tree.sealed(dir.join("seed"), {
            let at = at.clone();
            move |cipher| {
                part(
                    format!("{at}: its seed cannot be decrypted"),
                    cipher.decrypt_bytes(&seed),
                )
            }
        });

        let priority = rows(
            db,
            &format!("{at}: its priority"),
            "SELECT priority FROM app_priorities WHERE app = ?1",
            &[&name],
        )?;
        let scale = rows(
            db,
            &format!("{at}: its scale"),
            "SELECT deployment, scale FROM scaling_decisions WHERE app = ?1 ORDER BY deployment",
            &[&name],
        )?;
        let stopped = rows(
            db,
            &format!("{at}: its stopped resources"),
            "SELECT kind, name FROM stopped_resources WHERE app = ?1 ORDER BY kind, name",
            &[&name],
        )?;
        let schedules = rows(
            db,
            &format!("{at}: its schedules"),
            "SELECT action, cronexpr FROM action_schedules WHERE app = ?1 ORDER BY action, cronexpr",
            &[&name],
        )?;
        // The expiry a pin carries is the runtime's own reckoning of whether
        // the image is still wanted, not what the operator asked for, so it
        // is left out: the pin itself is the configuration.
        let pins = rows(
            db,
            &format!("{at}: its image pins"),
            "SELECT reference, pinned_at FROM image_pins WHERE app = ?1 ORDER BY reference",
            &[&name],
        )?;
        tree.json(
            dir.join("settings.json"),
            &json!({
                "priority": priority.first().map(|r| r["priority"].clone()).unwrap_or(Value::Null),
                "scale": array(scale),
                "stopped": array(stopped),
                "schedules": array(schedules),
                "image_pins": array(pins),
            }),
        );
    }
    Ok(())
}

fn host(db: &Db, tree: &mut Tree) -> Result<(), ExportError> {
    let host = Path::new("host");

    for template in part("the templates", templates::list(db))? {
        let dir = host
            .join("templates")
            .join(component("template", template.name.as_str())?);
        for (file, contents) in template.bundle.files() {
            tree.bytes(
                dir.join("definition")
                    .join(bundle_path(&format!("template {}", template.name), file)?),
                contents.to_vec(),
            );
        }
        tree.json(
            dir.join("template.json"),
            &json!({
                "name": template.name.as_str(),
                "description": template.description,
                "created_at": template.created_at,
                "provenance": template.source.to_json(&template.bundle),
            }),
        );
    }

    tree.json(host.join("site-volumes.json"), &array(rows(db, "the site volumes",
        "SELECT name, kind, host_path, source_app, source_volume, created_at FROM site_volumes ORDER BY name", &[])?));

    let mut services = rows(
        db,
        "the site services",
        "SELECT name, description, created_at FROM site_services ORDER BY name",
        &[],
    )?;
    for service in &mut services {
        let name = service["name"].as_str().unwrap().to_owned();
        let endpoints = rows(
            db,
            &format!("site service {name}: its endpoints"),
            "SELECT service_port, protocol, remote_host, remote_port, node_id
             FROM site_service_endpoints
             WHERE site_service = ?1 ORDER BY service_port, protocol, remote_host, remote_port",
            &[&name],
        )?;
        service.insert("endpoints".into(), array(endpoints));
    }
    tree.json(host.join("site-services.json"), &array(services));

    let mut ingresses = rows(db, "the site ingresses",
        "SELECT name, hostname, description, source, discovered_provider, discovered_key, tls_provider, created_at
         FROM site_ingresses ORDER BY name", &[])?;
    for ingress in &mut ingresses {
        let name = ingress["name"].as_str().unwrap().to_owned();
        let attachments = rows(
            db,
            &format!("site ingress {name}: its attachments"),
            "SELECT port, protocol, target_kind, target_app, target_service, redirect_url,
                    redirect_code, redirect_preserve_path, created_at
             FROM site_ingress_attachments WHERE site_ingress = ?1 ORDER BY port, protocol",
            &[&name],
        )?;
        ingress.insert("attachments".into(), array(attachments));
    }
    tree.json(host.join("site-ingresses.json"), &array(ingresses));

    tree.json(
        host.join("external-mappings.json"),
        &json!({
            "volumes": array(rows(db, "the external volume mappings",
                "SELECT app, external_name, target_kind, target_app, target_volume, read_only
                 FROM external_volume_mappings ORDER BY app, external_name", &[])?),
            "services": array(rows(db, "the external service mappings",
                "SELECT app, external_name, target_kind, target_app, target_service
                 FROM external_service_mappings ORDER BY app, external_name", &[])?),
        }),
    );

    tree.json(host.join("tls/policies.json"), &array(rows(db, "the TLS policies",
        "SELECT hostname, strategy, dns_provider, cert_id, updated_at FROM tls_policies ORDER BY hostname", &[])?));
    tree.json(
        host.join("tls/settings.json"),
        &array(rows(
            db,
            "the ACME settings",
            "SELECT contact_email, cert_profile, updated_at FROM tls_settings",
            &[],
        )?),
    );

    let providers = {
        let what = "the DNS providers";
        let mut stmt = part(what, db.conn.prepare(
            "SELECT name, kind, config_ciphertext, created_at, updated_at FROM tls_dns_providers ORDER BY name"))?;
        let rows = part(
            what,
            stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            }),
        )?;
        part(what, rows.collect::<rusqlite::Result<Vec<_>>>())?
    };
    tree.sealed(host.join("tls/dns-providers.json"), move |cipher| {
        let mut dns = Vec::new();
        for (name, kind, ciphertext, created_at, updated_at) in providers {
            let text = decrypt_text(
                cipher,
                &format!("the credentials of DNS provider {name:?}"),
                &ciphertext,
            )?;
            let config = serde_json::from_str(&text).unwrap_or(Value::String(text));
            dns.push(json!({ "name": name, "kind": kind, "config": config, "created_at": created_at, "updated_at": updated_at }));
        }
        Ok(json_bytes(&Value::Array(dns)))
    });

    let certificates = {
        let what = "the operator-supplied certificates";
        let mut stmt = part(what, db.conn.prepare(
            "SELECT id, hostname, state, origin, key_type, issuer, not_before, not_after, serial,
                    self_signed, note, requested_hostnames, created_at, updated_at, renews,
                    cert_pem, csr_pem, key_ciphertext
             FROM tls_certificates WHERE origin IN ('manual', 'csr') ORDER BY id"))?;
        let rows = part(
            what,
            stmt.query_map([], |r| {
                let mut meta = Map::new();
                for (i, name) in [
                    "id",
                    "hostname",
                    "state",
                    "origin",
                    "key_type",
                    "issuer",
                    "not_before",
                    "not_after",
                    "serial",
                    "self_signed",
                    "note",
                    "requested_hostnames",
                    "created_at",
                    "updated_at",
                    "renews",
                ]
                .into_iter()
                .enumerate()
                {
                    let value = match r.get_ref(i)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(n) => json!(n),
                        ValueRef::Real(n) => json!(n),
                        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
                        ValueRef::Blob(_) => Value::Null,
                    };
                    meta.insert(name.to_owned(), value);
                }
                Ok((
                    meta,
                    r.get::<_, Option<String>>(15)?,
                    r.get::<_, Option<String>>(16)?,
                    r.get::<_, Vec<u8>>(17)?,
                ))
            }),
        )?;
        part(what, rows.collect::<rusqlite::Result<Vec<_>>>())?
    };
    for (meta, cert_pem, csr_pem, key_ciphertext) in certificates {
        let id = meta["id"].as_i64().unwrap();
        let hostname = meta["hostname"].as_str().unwrap_or_default().to_owned();
        let dir = host.join("tls/certificates").join(id.to_string());
        tree.sealed(dir.join("key.pem"), move |cipher| {
            decrypt_text(
                cipher,
                &format!("the key of certificate {id} for {hostname}"),
                &key_ciphertext,
            )
            .map(String::into_bytes)
        });
        if let Some(pem) = cert_pem {
            tree.bytes(dir.join("cert.pem"), pem);
        }
        if let Some(pem) = csr_pem {
            tree.bytes(dir.join("csr.pem"), pem);
        }
        tree.json(dir.join("certificate.json"), &Value::Object(meta));
    }

    let registries = rows(
        db,
        "the allowed registries",
        "SELECT registry FROM allowed_registries ORDER BY registry",
        &[],
    )?;
    tree.json(
        host.join("registries.json"),
        &Value::Array(
            registries
                .into_iter()
                .map(|r| r["registry"].clone())
                .collect(),
        ),
    );

    tree.json(host.join("keys.json"), &json!({
        "authorized": array(rows(db, "the authorised keys", "SELECT fingerprint, label, added_at FROM authorized_keys ORDER BY fingerprint", &[])?),
        "revoked": array(rows(db, "the revoked keys", "SELECT fingerprint, revoked_at FROM revoked_keys ORDER BY fingerprint", &[])?),
    }));

    tree.json(
        host.join("restart-settings.json"),
        &array(rows(
            db,
            "the crash-loop settings",
            "SELECT threshold, window_secs, updated_at FROM restart_settings",
            &[],
        )?),
    );

    // spec: BKP#configuration-contents
    let what = "the Canopy DNS settings";
    let dns = part(
        what,
        db.conn
            .query_row(
                "SELECT enabled, addresses, updated_at FROM canopy_dns_settings",
                [],
                |r| {
                    Ok((
                        r.get::<_, bool>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional(),
    )?;
    if let Some((enabled, addresses, updated_at)) = dns {
        let addresses: Value = part(what, serde_json::from_str(&addresses))?;
        tree.json(
            host.join("canopy-dns.json"),
            &json!({
                "enabled": enabled,
                "addresses": addresses,
                "updated_at": updated_at,
            }),
        );
    }

    // spec: BKP#configuration-contents
    let mesh = part("the mesh settings", mesh::store::settings(db))?;
    let exposed = part("the exposed services", mesh::services::list(db))?;
    tree.json(
        host.join("mesh.json"),
        &json!({
            "description": mesh.description,
            "names": mesh.names,
            "peer_addresses": mesh.addresses,
            "relaying": mesh.relaying,
            "exposed_services": exposed,
        }),
    );
    Ok(())
}

#[cfg(test)]
mod tests;
