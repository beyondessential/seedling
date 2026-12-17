use rusqlite::{OptionalExtension, params};
use seedling_protocol::names::{AppName, POSTGRES_CLUSTER_KEY_PREFIX, PostgresClusterName};

use crate::runtime::db::Db;

/// A Postgres cluster as the runtime records it.
#[derive(Clone)]
pub struct ClusterRecord {
    pub name: PostgresClusterName,
    pub major: u32,
    pub base_image: String,
    /// The PostgreSQL version the base image runs, such as `18.1`; `None` for
    /// a cluster recorded before versions were.
    pub version: Option<String>,
    /// The user the base image runs PostgreSQL as.
    pub uid: u32,
    /// That user's group.
    pub gid: u32,
    pub budget_weight: f64,
    pub created_at: String,
    /// The extension images the cluster runs with.
    // spec: PGCL#extensions
    pub extension_images: Vec<RunningImage>,
}

/// An extension image a cluster runs with, as the host catalog gave it when
/// the cluster's set was worked out.
// spec: PGCL#extensions
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RunningImage {
    /// The image's name in the host catalog.
    pub name: String,
    pub image: String,
    /// The extensions the image supplies.
    pub supplies: Vec<String>,
    pub library_dirs: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
}

impl ClusterRecord {
    pub fn key(&self) -> AppName {
        self.name.key()
    }

    #[cfg(test)]
    pub(crate) fn for_tests(name: &str) -> Self {
        Self {
            name: PostgresClusterName::new(name).unwrap(),
            major: 18,
            base_image: "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie".to_owned(),
            version: Some("18.1".to_owned()),
            uid: 26,
            gid: 26,
            budget_weight: 1.0,
            created_at: "2026-12-12T00:00:00Z".to_owned(),
            extension_images: Vec::new(),
        }
    }
}

const COLUMNS: &str = "name, major, base_image, uid, gid, budget_weight, created_at, version, \
                       extension_images";

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClusterRecord> {
    Ok(ClusterRecord {
        name: row.get(0)?,
        major: row.get(1)?,
        base_image: row.get(2)?,
        uid: row.get(3)?,
        gid: row.get(4)?,
        budget_weight: row.get(5)?,
        created_at: row.get(6)?,
        version: row.get(7)?,
        extension_images: {
            let text: String = row.get(8)?;
            serde_json::from_str(&text).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    8,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?
        },
    })
}

/// Record a new cluster. `false` where a cluster of that name is already
/// recorded, in which case nothing is written.
// spec: PGCL#clusters
pub fn insert(db: &Db, record: &ClusterRecord) -> rusqlite::Result<bool> {
    let written = db.conn.execute(
        &format!(
            "INSERT INTO postgres_clusters ({COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
             ON CONFLICT(name) DO NOTHING"
        ),
        params![
            record.name,
            record.major,
            record.base_image,
            record.uid,
            record.gid,
            record.budget_weight,
            record.created_at,
            record.version,
            serde_json::to_string(&record.extension_images).expect("images serialise"),
        ],
    )?;
    Ok(written == 1)
}

pub fn get(db: &Db, name: &PostgresClusterName) -> rusqlite::Result<Option<ClusterRecord>> {
    db.conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM postgres_clusters WHERE name = ?1"),
            [name],
            from_row,
        )
        .optional()
}

/// Every recorded cluster, by name in ascending byte order.
pub fn list(db: &Db) -> rusqlite::Result<Vec<ClusterRecord>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {COLUMNS} FROM postgres_clusters ORDER BY name"
    ))?;
    stmt.query_map([], from_row)?.collect()
}

/// The recorded cluster whose key `app` is, if any.
///
/// The key's prefix only yields a candidate name; the recorded name decides,
/// matched in full against the `name` primary key. A key no cluster is
/// recorded under, and a name that carries no cluster key prefix, name none.
pub fn by_key(db: &Db, app: &AppName) -> rusqlite::Result<Option<ClusterRecord>> {
    let Some(candidate) = app.as_str().strip_prefix(POSTGRES_CLUSTER_KEY_PREFIX) else {
        return Ok(None);
    };
    db.conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM postgres_clusters WHERE name = ?1"),
            params![candidate],
            from_row,
        )
        .optional()
}

/// Refuses, rather than passing silently, where no cluster of that name is
/// recorded: both callers hold the clusters lock and have read the record
/// under it, so a row that is not there is a write nobody accounted for.
pub fn set_budget_weight(db: &Db, name: &PostgresClusterName, weight: f64) -> rusqlite::Result<()> {
    written(db.conn.execute(
        "UPDATE postgres_clusters SET budget_weight = ?2 WHERE name = ?1",
        params![name, weight],
    )?)
}

/// Record the cluster's new base image, with what its probe read of it.
/// Refuses where no cluster of that name is recorded, as `set_budget_weight`
/// does and for the same reason.
// spec: PGCL#images
pub fn set_base_image(
    db: &Db,
    name: &PostgresClusterName,
    image: &str,
    version: &str,
    uid: u32,
    gid: u32,
) -> rusqlite::Result<()> {
    written(db.conn.execute(
        "UPDATE postgres_clusters SET base_image = ?2, version = ?3, uid = ?4, gid = ?5 \
         WHERE name = ?1",
        params![name, image, version, uid, gid],
    )?)
}

/// Record the extension images the cluster runs with from its next start.
/// Refuses where no cluster of that name is recorded, as `set_budget_weight`
/// does and for the same reason.
// spec: PGCL#extensions
pub fn set_extension_images(
    db: &Db,
    name: &PostgresClusterName,
    images: &[RunningImage],
) -> rusqlite::Result<()> {
    written(db.conn.execute(
        "UPDATE postgres_clusters SET extension_images = ?2 WHERE name = ?1",
        params![
            name,
            serde_json::to_string(images).expect("images serialise")
        ],
    )?)
}

/// Refuses where no cluster of that name is recorded, as `set_budget_weight`
/// does and for the same reason.
pub fn delete(db: &Db, name: &PostgresClusterName) -> rusqlite::Result<()> {
    written(
        db.conn
            .execute("DELETE FROM postgres_clusters WHERE name = ?1", [name])?,
    )
}

/// One row written is what every one of these statements expects.
fn written(rows: usize) -> rusqlite::Result<()> {
    if rows == 1 {
        Ok(())
    } else {
        Err(rusqlite::Error::StatementChangedRows(rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_cluster_of_one_name_is_not_recorded() {
        let db = Db::open_in_memory().unwrap();
        assert!(insert(&db, &ClusterRecord::for_tests("main")).unwrap());
        let mut other = ClusterRecord::for_tests("main");
        other.major = 19;
        assert!(!insert(&db, &other).unwrap());
        assert_eq!(get(&db, &other.name).unwrap().unwrap().major, 18);
    }

    #[test]
    fn a_cluster_is_found_by_its_key_and_an_app_name_is_not() {
        let db = Db::open_in_memory().unwrap();
        insert(&db, &ClusterRecord::for_tests("main")).unwrap();
        let key = PostgresClusterName::new("main").unwrap().key();
        assert_eq!(by_key(&db, &key).unwrap().unwrap().name, "main");
        assert!(
            by_key(&db, &AppName::new("main").unwrap())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_key_names_only_the_cluster_recorded_under_it() {
        let db = Db::open_in_memory().unwrap();
        for name in ["main", "main-two", "other"] {
            insert(&db, &ClusterRecord::for_tests(name)).unwrap();
        }
        for name in ["main", "main-two", "other"] {
            let key = PostgresClusterName::new(name).unwrap().key();
            assert_eq!(by_key(&db, &key).unwrap().unwrap().name, name);
        }
        let unrecorded = PostgresClusterName::new("absent").unwrap().key();
        assert!(by_key(&db, &unrecorded).unwrap().is_none());
        let prefix_only = AppName::new_unchecked(POSTGRES_CLUSTER_KEY_PREFIX);
        assert!(by_key(&db, &prefix_only).unwrap().is_none());
        // The prefix names a cluster only where the name begins with it.
        let embedded = AppName::new_unchecked(format!("app{POSTGRES_CLUSTER_KEY_PREFIX}main"));
        assert!(by_key(&db, &embedded).unwrap().is_none());
    }

    #[test]
    fn clusters_list_by_name() {
        let db = Db::open_in_memory().unwrap();
        insert(&db, &ClusterRecord::for_tests("zeta")).unwrap();
        insert(&db, &ClusterRecord::for_tests("alpha")).unwrap();
        let names: Vec<_> = list(&db).unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["alpha", "zeta"]);
    }
}
