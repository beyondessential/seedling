//! The apps that rely on Canopy, as stored.

use rusqlite::params;

use crate::runtime::db::Db;

/// An app that declares a Canopy application type, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanopyApp {
    pub app: String,
    pub canopy_type: String,
    /// The `health/app` result graded before a lifecycle operation began.
    pub last_grade: Option<String>,
}

// spec: CNR#applications
/// Record the Canopy type an app's definition declares, or that it declares
/// none. A change of type drops the grade held for the old one.
pub fn sync_app_type(db: &Db, app: &str, canopy_type: Option<&str>) -> rusqlite::Result<()> {
    match canopy_type {
        Some(canopy_type) => {
            db.conn.execute(
                "INSERT INTO canopy_apps (app, type) VALUES (?1, ?2) \
                 ON CONFLICT(app) DO UPDATE SET \
                    last_grade = CASE WHEN type = excluded.type THEN last_grade ELSE NULL END, \
                    type = excluded.type",
                params![app, canopy_type],
            )?;
        }
        None => delete_app(db, app)?,
    }
    Ok(())
}

/// Forget an app's Canopy type, as when it is deregistered.
pub fn delete_app(db: &Db, app: &str) -> rusqlite::Result<()> {
    db.conn
        .execute("DELETE FROM canopy_apps WHERE app = ?1", params![app])?;
    Ok(())
}

// spec: CNR#application-health
/// Hold `grade` against `app` for an operation that follows, or `None` to
/// drop the one held.
pub fn set_last_grade(db: &Db, app: &str, grade: Option<&str>) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE canopy_apps SET last_grade = ?2 WHERE app = ?1",
        params![app, grade],
    )?;
    Ok(())
}

// spec: CNR#relying-on-canopy
/// Every app that declares a Canopy type, by app name.
pub fn list_apps(db: &Db) -> rusqlite::Result<Vec<CanopyApp>> {
    let mut stmt = db
        .conn
        .prepare("SELECT app, type, last_grade FROM canopy_apps ORDER BY app")?;
    stmt.query_map([], |row| {
        Ok(CanopyApp {
            app: row.get(0)?,
            canopy_type: row.get(1)?,
            last_grade: row.get(2)?,
        })
    })?
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        Db::open_in_memory().expect("in-memory db")
    }

    // spec: CNR#applications
    #[test]
    fn reapplying_the_same_type_keeps_the_grade_and_a_change_drops_it() {
        let db = db();
        sync_app_type(&db, "central", Some("tamanu-central")).unwrap();
        set_last_grade(&db, "central", Some("passed")).unwrap();
        sync_app_type(&db, "central", Some("tamanu-central")).unwrap();
        let apps = list_apps(&db).unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].last_grade.as_deref(), Some("passed"));

        sync_app_type(&db, "central", Some("tamanu-facility")).unwrap();
        let apps = list_apps(&db).unwrap();
        assert_eq!(apps[0].canopy_type, "tamanu-facility");
        assert_eq!(
            apps[0].last_grade, None,
            "a grade of one application is not the grade of another"
        );
    }

    // spec: CNR#applications
    #[test]
    fn no_type_removes_the_row() {
        let db = db();
        sync_app_type(&db, "a", Some("x")).unwrap();
        sync_app_type(&db, "b", Some("x")).unwrap();
        sync_app_type(&db, "a", None).unwrap();
        let apps = list_apps(&db).unwrap();
        assert_eq!(
            apps.iter().map(|a| a.app.as_str()).collect::<Vec<_>>(),
            ["b"]
        );
        sync_app_type(&db, "never-there", None).unwrap();
    }
}
