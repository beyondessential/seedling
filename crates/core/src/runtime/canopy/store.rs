//! The apps that rely on Canopy, and the Canopy applications they are
//! reported as, as stored.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params;

use crate::{defs::app::CanopyApplications, runtime::db::Db};

/// An app that declares a Canopy application type, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanopyApp {
    pub app: String,
    /// The type of the app's own Canopy application.
    pub canopy_type: String,
}

/// The Canopy applications of one app, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppApplications {
    pub app: String,
    /// The type of the app's own application.
    pub own: String,
    /// Every application's type, the app's own first and the rest ascending,
    /// each with the `health/app` result graded before a lifecycle operation
    /// began.
    pub applications: Vec<(String, Option<String>)>,
    /// The type of each resource that belongs to an application other than
    /// the app's own, by resource type name and resource name.
    pub resources: BTreeMap<(String, String), String>,
}

impl AppApplications {
    /// The types of the applications, the app's own first.
    pub fn types(&self) -> impl Iterator<Item = &str> {
        self.applications.iter().map(|(t, _)| t.as_str())
    }

    /// The type of the application the resource of `resource_type` and
    /// `resource_name` belongs to. A thing that is no resource of the app
    /// belongs to the app's own.
    // spec: CNR#canopy-applications-of-an-app
    pub fn application_of(&self, resource_type: &str, resource_name: &str) -> &str {
        self.resources
            .get(&(resource_type.to_owned(), resource_name.to_owned()))
            .map_or(self.own.as_str(), String::as_str)
    }

    /// The key `application_type`'s application is reported under.
    // spec: CNR#applications
    pub fn key(&self, application_type: &str) -> String {
        application_key(&self.app, &self.own, application_type)
    }
}

/// The key an app's application of `application_type` is reported under: the
/// app's name for its own, and the name, a `/` and the type for any other.
// spec: CNR#applications
pub fn application_key(app: &str, own: &str, application_type: &str) -> String {
    if application_type == own {
        app.to_owned()
    } else {
        format!("{app}/{application_type}")
    }
}

// spec: CNR#canopy-applications-of-an-app
// spec: CNR#application-health
/// Record the Canopy applications an app's definition declares, or that it
/// declares none, replacing what was recorded.
///
/// An application that is no longer one of the app's loses the result held
/// for it, and one that stays keeps it.
pub fn sync_applications(
    db: &Db,
    app: &str,
    applications: Option<&CanopyApplications>,
) -> rusqlite::Result<()> {
    db.atomically(|db| {
        let Some(applications) = applications else {
            return delete_app(db, app);
        };
        db.conn.execute(
            "INSERT INTO canopy_apps (app, type) VALUES (?1, ?2) \
             ON CONFLICT(app) DO UPDATE SET type = excluded.type",
            params![app, applications.own],
        )?;

        let types: BTreeSet<&str> = applications.types().into_iter().collect();
        let held: Vec<String> = {
            let mut stmt = db
                .conn
                .prepare("SELECT type FROM canopy_applications WHERE app = ?1")?;
            stmt.query_map([app], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for gone in held.iter().filter(|t| !types.contains(t.as_str())) {
            db.conn.execute(
                "DELETE FROM canopy_applications WHERE app = ?1 AND type = ?2",
                params![app, gone],
            )?;
        }
        for application in &types {
            db.conn.execute(
                "INSERT INTO canopy_applications (app, type) VALUES (?1, ?2) \
                 ON CONFLICT(app, type) DO NOTHING",
                params![app, application],
            )?;
        }

        db.conn.execute(
            "DELETE FROM canopy_resource_applications WHERE app = ?1",
            [app],
        )?;
        for (resource, application) in &applications.others {
            db.conn.execute(
                "INSERT INTO canopy_resource_applications (app, resource_type, resource_name, type) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(app, resource_type, resource_name) DO UPDATE SET type = excluded.type",
                params![app, resource.kind.type_name(), resource.name.as_str(), application],
            )?;
        }
        Ok(())
    })
}

/// Record that an app declares only its own Canopy application type.
#[cfg(test)]
pub fn sync_app_type(db: &Db, app: &str, canopy_type: Option<&str>) -> rusqlite::Result<()> {
    let applications = canopy_type.map(|own| CanopyApplications {
        own: own.to_owned(),
        others: BTreeMap::new(),
    });
    sync_applications(db, app, applications.as_ref())
}

/// Forget an app's Canopy applications, as when it is deregistered.
pub fn delete_app(db: &Db, app: &str) -> rusqlite::Result<()> {
    for table in [
        "canopy_apps",
        "canopy_applications",
        "canopy_resource_applications",
    ] {
        db.conn
            .execute(&format!("DELETE FROM {table} WHERE app = ?1"), params![app])?;
    }
    Ok(())
}

// spec: CNR#application-health
/// Hold `grade` against `app`'s application of `application_type` for an
/// operation that follows, or `None` to drop the one held.
pub fn set_last_grade(
    db: &Db,
    app: &str,
    application_type: &str,
    grade: Option<&str>,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE canopy_applications SET last_grade = ?3 WHERE app = ?1 AND type = ?2",
        params![app, application_type, grade],
    )?;
    Ok(())
}

// spec: CNR#relying-on-canopy
/// Every app that declares a Canopy type, by app name.
pub fn list_apps(db: &Db) -> rusqlite::Result<Vec<CanopyApp>> {
    let mut stmt = db
        .conn
        .prepare("SELECT app, type FROM canopy_apps ORDER BY app")?;
    stmt.query_map([], |row| {
        Ok(CanopyApp {
            app: row.get(0)?,
            canopy_type: row.get(1)?,
        })
    })?
    .collect()
}

// spec: CNR#canopy-applications-of-an-app
/// The Canopy applications of every app that relies on Canopy, by app name.
pub fn list_applications(db: &Db) -> rusqlite::Result<Vec<AppApplications>> {
    read_applications(db, None)
}

// spec: CNR#canopy-applications-of-an-app
/// The Canopy applications of `app`, or `None` when it does not rely on
/// Canopy.
pub fn applications_of(db: &Db, app: &str) -> rusqlite::Result<Option<AppApplications>> {
    Ok(read_applications(db, Some(app))?.pop())
}

/// The Canopy applications of `only`, or of every app relying on Canopy when
/// it is `None`, by app name.
fn read_applications(db: &Db, only: Option<&str>) -> rusqlite::Result<Vec<AppApplications>> {
    let mut apps: BTreeMap<String, AppApplications> = {
        let mut stmt = db
            .conn
            .prepare("SELECT app, type FROM canopy_apps WHERE ?1 IS NULL OR app = ?1")?;
        stmt.query_map([only], |row| {
            let app: String = row.get(0)?;
            Ok((
                app.clone(),
                AppApplications {
                    app,
                    own: row.get(1)?,
                    applications: Vec::new(),
                    resources: BTreeMap::new(),
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?
    };

    let mut stmt = db.conn.prepare(
        "SELECT a.app, a.type, a.last_grade FROM canopy_applications a \
         JOIN canopy_apps c ON c.app = a.app \
         WHERE ?1 IS NULL OR a.app = ?1 \
         ORDER BY a.app, a.type <> c.type, a.type",
    )?;
    let rows = stmt.query_map([only], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    for row in rows {
        let (app, application_type, grade) = row?;
        if let Some(entry) = apps.get_mut(&app) {
            entry.applications.push((application_type, grade));
        }
    }

    let mut stmt = db.conn.prepare(
        "SELECT app, resource_type, resource_name, type FROM canopy_resource_applications \
         WHERE ?1 IS NULL OR app = ?1",
    )?;
    let rows = stmt.query_map([only], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (app, resource_type, resource_name, application_type) = row?;
        if let Some(entry) = apps.get_mut(&app) {
            entry
                .resources
                .insert((resource_type, resource_name), application_type);
        }
    }
    Ok(apps.into_values().collect())
}

#[cfg(test)]
mod tests {
    use crate::defs::resource::{ResourceId, ResourceKind};

    use super::*;

    fn db() -> Db {
        Db::open_in_memory().expect("in-memory db")
    }

    fn declared(own: &str, others: &[(ResourceKind, &str, &str)]) -> CanopyApplications {
        CanopyApplications {
            own: own.to_owned(),
            others: others
                .iter()
                .map(|(kind, name, ty)| {
                    (
                        ResourceId {
                            kind: *kind,
                            name: std::sync::Arc::new((*name).to_owned()),
                        },
                        (*ty).to_owned(),
                    )
                })
                .collect(),
        }
    }

    fn grade_of(db: &Db, app: &str, ty: &str) -> Option<String> {
        list_applications(db)
            .unwrap()
            .into_iter()
            .find(|a| a.app == app)
            .and_then(|a| a.applications.into_iter().find(|(t, _)| t == ty))
            .and_then(|(_, grade)| grade)
    }

    // spec: CNR#application-health
    #[test]
    fn reapplying_the_same_applications_keeps_their_grades_and_a_change_drops_them() {
        let db = db();
        sync_app_type(&db, "central", Some("tamanu-central")).unwrap();
        set_last_grade(&db, "central", "tamanu-central", Some("passed")).unwrap();
        sync_app_type(&db, "central", Some("tamanu-central")).unwrap();
        assert_eq!(
            grade_of(&db, "central", "tamanu-central").as_deref(),
            Some("passed")
        );

        sync_app_type(&db, "central", Some("tamanu-facility")).unwrap();
        let apps = list_applications(&db).unwrap();
        assert_eq!(apps[0].own, "tamanu-facility");
        assert_eq!(
            apps[0].applications,
            [("tamanu-facility".to_owned(), None)],
            "a grade of one application is not the grade of another"
        );
    }

    // spec: CNR#canopy-applications-of-an-app
    #[test]
    fn an_application_no_resource_declares_any_longer_is_forgotten_with_its_grade() {
        let db = db();
        let both = declared(
            "tamanu",
            &[(ResourceKind::Deployment, "database", "postgres")],
        );
        sync_applications(&db, "central", Some(&both)).unwrap();
        set_last_grade(&db, "central", "postgres", Some("failed")).unwrap();
        set_last_grade(&db, "central", "tamanu", Some("passed")).unwrap();

        sync_applications(&db, "central", Some(&both)).unwrap();
        assert_eq!(
            grade_of(&db, "central", "postgres").as_deref(),
            Some("failed")
        );

        sync_app_type(&db, "central", Some("tamanu")).unwrap();
        let apps = list_applications(&db).unwrap();
        assert_eq!(
            apps[0].applications,
            [("tamanu".to_owned(), Some("passed".to_owned()))]
        );
        assert!(apps[0].resources.is_empty());
    }

    // spec: CNR#canopy-applications-of-an-app
    #[test]
    fn applications_list_the_apps_own_first_and_map_each_resource() {
        let db = db();
        let apps = declared(
            "tamanu",
            &[
                (ResourceKind::Deployment, "database", "postgres"),
                (ResourceKind::Volume, "database-data", "postgres"),
                (ResourceKind::Job, "cache", "aaa-redis"),
            ],
        );
        sync_applications(&db, "central", Some(&apps)).unwrap();

        let stored = list_applications(&db).unwrap().remove(0);
        assert_eq!(
            stored.types().collect::<Vec<_>>(),
            ["tamanu", "aaa-redis", "postgres"]
        );
        assert_eq!(stored.application_of("deployment", "database"), "postgres");
        assert_eq!(stored.application_of("deployment", "web"), "tamanu");
        assert_eq!(stored.application_of("gate", "ready"), "tamanu");
        assert_eq!(stored.key("tamanu"), "central");
        assert_eq!(stored.key("postgres"), "central/postgres");
    }

    // spec: CNR#canopy-applications-of-an-app
    #[test]
    fn no_applications_removes_everything_recorded_for_the_app() {
        let db = db();
        let apps = declared("x", &[(ResourceKind::Volume, "database-data", "postgres")]);
        sync_applications(&db, "a", Some(&apps)).unwrap();
        sync_app_type(&db, "b", Some("x")).unwrap();
        sync_applications(&db, "a", None).unwrap();
        let stored = list_applications(&db).unwrap();
        assert_eq!(
            stored.iter().map(|a| a.app.as_str()).collect::<Vec<_>>(),
            ["b"]
        );
        let mapped: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM canopy_resource_applications",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(mapped, 0);
        sync_applications(&db, "never-there", None).unwrap();
    }

    // spec: CNR#canopy-applications-of-an-app
    #[test]
    fn what_is_recorded_is_what_a_fresh_read_finds() {
        let db = db();
        let apps = declared("x", &[(ResourceKind::Volume, "database-data", "postgres")]);
        sync_applications(&db, "a", Some(&apps)).unwrap();
        let before = list_applications(&db).unwrap();
        assert_eq!(list_applications(&db).unwrap(), before);
        assert_eq!(before[0].resources.len(), 1);
    }

    // spec: CNR#canopy-applications-of-an-app
    #[test]
    fn one_apps_applications_are_read_as_the_list_has_them() {
        let db = db();
        let apps = declared("x", &[(ResourceKind::Volume, "database-data", "postgres")]);
        sync_applications(&db, "a", Some(&apps)).unwrap();
        sync_app_type(&db, "b", Some("y")).unwrap();
        let listed = list_applications(&db).unwrap();
        assert_eq!(
            applications_of(&db, "a").unwrap().as_ref(),
            Some(&listed[0])
        );
        assert_eq!(
            applications_of(&db, "b").unwrap().as_ref(),
            Some(&listed[1])
        );
        assert_eq!(applications_of(&db, "c").unwrap(), None);
    }
}
