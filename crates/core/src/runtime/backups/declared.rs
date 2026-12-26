//! The backups apps declare, as recorded.
//!
//! - **Who writes it?** Each adoption of a definition that evaluated, and the
//!   daemon as it starts, for each app whose definition evaluates ([`sync`]);
//!   an app's deregistration ([`delete_app`]).
//! - **Which restart path reads it?** The scheduler task reads the host's app
//!   backups on every pass, so an app whose definition fails to evaluate when
//!   the daemon starts keeps the backups it last declared.
//! - **What does an abort leave?** An app's declarations are replaced in one
//!   transaction, so they are the earlier ones or the new ones whole.
//! - **Which test severs memory between the write and the read?** The
//!   service's tests restart it over the same database and find an app
//!   backup's back-off again.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{OptionalExtension as _, params};
use seedling_protocol::names::AppName;

use super::BackupSource;
use crate::{defs::backup::BackupDef, reserved, runtime::db::Db};

/// An app that is in the `Installed` install phase.
// spec: BKP#app-backups
const INSTALLED: &str = "SELECT name FROM registered_apps WHERE installed = 1 AND uninstalling = 0";

fn names_json(names: &BTreeSet<String>) -> String {
    serde_json::to_string(names).expect("names serialise")
}

fn names(column: usize, text: &str) -> rusqlite::Result<BTreeSet<String>> {
    serde_json::from_str(text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            format!("the volumes recorded for a backup cannot be read: {e}").into(),
        )
    })
}

fn covered(row: &rusqlite::Row<'_>, volumes: usize) -> rusqlite::Result<BackupDef> {
    Ok(BackupDef {
        volumes: names(volumes, &row.get::<_, String>(volumes)?)?,
        external_volumes: names(volumes + 1, &row.get::<_, String>(volumes + 1)?)?,
    })
}

/// Record the backups `app`'s definition declares, by type, in place of those
/// recorded before. Not to be called for a definition that did not evaluate,
/// which says nothing of its backups.
pub fn sync(
    db: &Db,
    app: &AppName,
    declared: &BTreeMap<String, BackupDef>,
) -> rusqlite::Result<()> {
    db.atomically(|db| {
        db.conn
            .execute("DELETE FROM app_backups WHERE app = ?1", [app])?;
        for (backup_type, backup) in declared {
            db.conn.execute(
                "INSERT INTO app_backups (app, type, volumes, external_volumes)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    app,
                    backup_type,
                    names_json(&backup.volumes),
                    names_json(&backup.external_volumes)
                ],
            )?;
        }
        Ok(())
    })
}

// spec: BKP#runs-outliving-their-app-backup
/// Forget the backups of a deregistered app and what is recorded of their
/// runs. Reports of its runs still to be sent are kept.
pub fn delete_app(db: &Db, app: &AppName) -> rusqlite::Result<()> {
    db.atomically(|db| {
        db.conn
            .execute("DELETE FROM app_backups WHERE app = ?1", [app])?;
        // The app's name keys its app backups, and may key a source of
        // another kind: the rows to forget are those the app's name keys as
        // one of its own backups.
        let mut stmt = db
            .conn
            .prepare("SELECT id, type FROM backup_sources WHERE instance = ?1")?;
        let keyed: Vec<(i64, String)> = stmt
            .query_map([app], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (id, backup_type) in keyed {
            if reserved::check_backup_type(&backup_type).is_ok() {
                db.conn
                    .execute("DELETE FROM backup_sources WHERE id = ?1", [id])?;
            }
        }
        Ok(())
    })
}

// spec: BKP#app-backups
/// Every app backup of the host, ordered by app and then by type.
pub fn list(db: &Db) -> rusqlite::Result<Vec<BackupSource>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT app, type FROM app_backups WHERE app IN ({INSTALLED}) ORDER BY app, type"
    ))?;
    stmt.query_map([], |row| {
        Ok(BackupSource::App {
            app: row.get(0)?,
            backup_type: row.get(1)?,
        })
    })?
    .collect()
}

// spec: BKP#app-backups
/// What `app`'s backup of `backup_type` covers, or `None` where that is not
/// one of the host's app backups.
pub fn get(db: &Db, app: &AppName, backup_type: &str) -> rusqlite::Result<Option<BackupDef>> {
    db.conn
        .query_row(
            &format!(
                "SELECT volumes, external_volumes FROM app_backups
                 WHERE app = ?1 AND type = ?2 AND app IN ({INSTALLED})"
            ),
            params![app, backup_type],
            |row| covered(row, 0),
        )
        .optional()
}

/// Every app that declares a backup, installed or not.
pub fn declaring_apps(db: &Db) -> rusqlite::Result<BTreeSet<AppName>> {
    let mut stmt = db.conn.prepare("SELECT DISTINCT app FROM app_backups")?;
    stmt.query_map([], |row| row.get(0))?.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::backups::store;

    fn app(name: &str) -> AppName {
        AppName::new_unchecked(name)
    }

    fn covering(volumes: &[&str]) -> BackupDef {
        BackupDef {
            volumes: volumes.iter().map(|v| (*v).to_owned()).collect(),
            external_volumes: BTreeSet::from(["shared".to_owned()]),
        }
    }

    fn declaring(types: &[&str]) -> BTreeMap<String, BackupDef> {
        types
            .iter()
            .map(|t| ((*t).to_owned(), covering(&["data"])))
            .collect()
    }

    fn register(db: &Db, name: &str, installed: bool, uninstalling: bool) {
        db.conn
            .execute(
                "INSERT INTO registered_apps (name, installed, uninstalling) VALUES (?1, ?2, ?3)
                 ON CONFLICT(name) DO UPDATE SET
                    installed = excluded.installed, uninstalling = excluded.uninstalling",
                params![name, installed, uninstalling],
            )
            .unwrap();
    }

    fn listed(db: &Db) -> Vec<String> {
        list(db).unwrap().iter().map(ToString::to_string).collect()
    }

    // spec: BKP#app-backups
    #[test]
    fn only_an_installed_apps_declarations_are_app_backups() {
        let db = Db::open_in_memory().unwrap();
        for (name, installed, uninstalling) in [
            ("here", true, false),
            ("going", true, true),
            ("never", false, false),
        ] {
            register(&db, name, installed, uninstalling);
            sync(&db, &app(name), &declaring(&["tamanu-files", "media"])).unwrap();
        }
        assert_eq!(listed(&db), ["media of here", "tamanu-files of here"]);
        assert_eq!(
            get(&db, &app("here"), "media").unwrap(),
            Some(covering(&["data"]))
        );
        assert_eq!(get(&db, &app("going"), "media").unwrap(), None);
        assert_eq!(get(&db, &app("here"), "other").unwrap(), None);
        assert_eq!(declaring_apps(&db).unwrap().len(), 3);
    }

    // spec: BKP#app-backups
    #[test]
    fn a_new_definition_replaces_what_the_last_declared() {
        let db = Db::open_in_memory().unwrap();
        register(&db, "here", true, false);
        sync(&db, &app("here"), &declaring(&["media", "files"])).unwrap();
        let wider = BTreeMap::from([("media".to_owned(), covering(&["data", "more"]))]);
        sync(&db, &app("here"), &wider).unwrap();
        assert_eq!(listed(&db), ["media of here"]);
        assert_eq!(
            get(&db, &app("here"), "media").unwrap(),
            Some(covering(&["data", "more"]))
        );
        sync(&db, &app("here"), &BTreeMap::new()).unwrap();
        assert!(listed(&db).is_empty());
    }

    // spec: BKP#runs-outliving-their-app-backup
    #[test]
    fn deregistering_forgets_the_apps_runs_and_no_others() {
        let db = Db::open_in_memory().unwrap();
        for name in ["here", "other"] {
            register(&db, name, true, false);
            sync(&db, &app(name), &declaring(&["media"])).unwrap();
            let source = BackupSource::App {
                app: app(name),
                backup_type: "media".into(),
            };
            store::claim(&db, &source).unwrap().unwrap();
        }
        store::keep_unsent(&db, "run", "{}").unwrap();

        delete_app(&db, &app("here")).unwrap();
        assert_eq!(listed(&db), ["media of other"]);
        let instances: Vec<String> = db
            .conn
            .prepare("SELECT instance FROM backup_sources")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(instances, ["other"]);
        assert!(store::is_unsent(&db, "run").unwrap());
    }

    // spec: BKP#runs-outliving-their-app-backup
    #[test]
    fn deregistering_forgets_what_is_keyed_as_the_apps_backups_and_no_other_source() {
        let db = Db::open_in_memory().unwrap();
        register(&db, "here", true, false);
        sync(&db, &app("here"), &declaring(&["media"])).unwrap();
        store::claim(
            &db,
            &BackupSource::App {
                app: app("here"),
                backup_type: "media".to_owned(),
            },
        )
        .unwrap()
        .unwrap();
        // Sources of other kinds whose key is the app's name as well.
        let others = [
            crate::runtime::backups::POSTGRES_TYPE,
            "bestool-sql-audit-logs",
        ];
        for backup_type in others {
            db.conn
                .execute(
                    "INSERT INTO backup_sources (type, instance) VALUES (?1, 'here')",
                    [backup_type],
                )
                .unwrap();
        }

        delete_app(&db, &app("here")).unwrap();
        let kept: Vec<(String, String)> = db
            .conn
            .prepare("SELECT type, instance FROM backup_sources ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(kept, others.map(|ty| (ty.to_owned(), "here".to_owned())));
    }
}
