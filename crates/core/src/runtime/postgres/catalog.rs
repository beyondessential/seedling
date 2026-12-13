//! The host catalog: the Postgres images a host's clusters can take, by major
//! version. It is the published catalog the runtime last fetched, with the
//! entries an operator added laid over it.
//!
//! The two are stored apart and combined each time the catalog is read, so an
//! operator's entry that replaced a fetched one goes back to replacing nothing
//! once a fetch drops that entry, and removing it brings the fetched one back.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};
use seedling_protocol::names::check_postgres_extension_name;

use crate::{defs::container::check_image_ref, runtime::db::Db};

pub mod fetch;
pub mod published;

/// What an entry is an image of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// An image of PostgreSQL itself.
    Base,
    /// An image holding one extension's files.
    Extension,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Extension => "extension",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "base" => Some(Self::Base),
            "extension" => Some(Self::Extension),
            _ => None,
        }
    }
}

/// What an entry is for: a base image of a major version, or an extension
/// image of one. No two entries of one source share a key.
///
/// Keys order by major version, then kind, then name, which is the order the
/// catalog is listed in: the fields are declared in that order for it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub major: u32,
    pub kind: Kind,
    /// The extension image's name, `None` for a base image.
    pub name: Option<String>,
}

impl Key {
    pub fn base(major: u32) -> Self {
        Self {
            kind: Kind::Base,
            major,
            name: None,
        }
    }

    pub fn extension(major: u32, name: impl Into<String>) -> Self {
        Self {
            kind: Kind::Extension,
            major,
            name: Some(name.into()),
        }
    }

    /// The name as it is stored: a base image's is empty, so the stored key is
    /// never NULL.
    fn stored_name(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }
}

/// One image of the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub key: Key,
    pub image: String,
    /// An extension image's library directories, each a path within the image.
    pub library_dirs: Vec<String>,
    /// An extension image's environment variables.
    pub env: BTreeMap<String, String>,
}

impl Entry {
    /// Refuse an entry that breaks the catalog's rules, saying why.
    // spec: PGM#host-catalog
    pub fn check(&self) -> Result<(), String> {
        check_image_ref(&self.image)?;
        match (&self.key.kind, &self.key.name) {
            (Kind::Base, None) => {
                if !self.library_dirs.is_empty() || !self.env.is_empty() {
                    return Err(
                        "a base image takes no library directories or environment".to_owned()
                    );
                }
            }
            (Kind::Extension, Some(name)) => check_postgres_extension_name(name)?,
            (Kind::Base, Some(_)) => return Err("a base image takes no name".to_owned()),
            (Kind::Extension, None) => return Err("an extension image needs a name".to_owned()),
        }
        for dir in &self.library_dirs {
            check_library_dir(dir)?;
        }
        for name in self.env.keys() {
            check_env_name(name)?;
        }
        Ok(())
    }
}

// spec: PGM#host-catalog
fn check_library_dir(dir: &str) -> Result<(), String> {
    let path = std::path::Path::new(dir);
    if dir.is_empty() || path.is_absolute() {
        return Err(format!(
            "library directory {dir:?} must be a relative path within the image"
        ));
    }
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(format!("library directory {dir:?} must not hold `..`"));
    }
    Ok(())
}

// spec: PGM#host-catalog
fn check_env_name(name: &str) -> Result<(), String> {
    let ok = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "environment variable name {name:?} must be ASCII letters, digits and _, \
             starting with a letter or _"
        ))
    }
}

/// Where an entry of the host catalog comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Fetched,
    /// An operator's entry, with the image of the fetched entry it replaces.
    Operator {
        replaces: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEntry {
    pub entry: Entry,
    pub source: Source,
}

/// The host catalog as it stands.
#[derive(Debug, Clone, Default)]
pub struct HostCatalog {
    /// When the published catalog was last fetched, `None` before any fetch
    /// has succeeded.
    pub fetched_at: Option<String>,
    /// Ordered by major version, then kind, then name.
    pub entries: Vec<HostEntry>,
}

impl HostCatalog {
    /// The latest major version the catalog has a base image for.
    // spec: PGCL#clusters
    pub fn latest_major(&self) -> Option<u32> {
        self.entries
            .iter()
            .filter(|e| e.entry.key.kind == Kind::Base)
            .map(|e| e.entry.key.major)
            .max()
    }

    /// The catalog's base image for `major`.
    // spec: PGCL#images
    pub fn base_image(&self, major: u32) -> Option<&Entry> {
        self.entries
            .iter()
            .map(|e| &e.entry)
            .find(|e| e.key == Key::base(major))
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("a list or map of strings always serialises")
}

fn from_json<T: serde::de::DeserializeOwned>(column: usize, raw: &str) -> rusqlite::Result<T> {
    serde_json::from_str(raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(e))
    })
}

const COLUMNS: &str = "kind, major, name, image, library_dirs, env";

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    let kind: String = row.get(0)?;
    let kind = Kind::parse(&kind).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("unknown catalog entry kind {kind:?}").into(),
        )
    })?;
    let name: String = row.get(2)?;
    let library_dirs: String = row.get(4)?;
    let env: String = row.get(5)?;
    Ok(Entry {
        key: Key {
            kind,
            major: row.get(1)?,
            name: (kind == Kind::Extension).then_some(name),
        },
        image: row.get(3)?,
        library_dirs: from_json(4, &library_dirs)?,
        env: from_json(5, &env)?,
    })
}

fn entries_of(db: &Db, table: &str) -> rusqlite::Result<BTreeMap<Key, Entry>> {
    let mut stmt = db.conn.prepare(&format!("SELECT {COLUMNS} FROM {table}"))?;
    stmt.query_map([], from_row)?
        .map(|e| e.map(|e| (e.key.clone(), e)))
        .collect()
}

fn fetched_at(db: &Db) -> rusqlite::Result<Option<String>> {
    db.conn
        .query_row(
            "SELECT fetched_at FROM postgres_catalog_state WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
}

/// When the published catalog was last fetched, if it ever has been.
pub fn last_fetched(db: &Db) -> rusqlite::Result<Option<jiff::Timestamp>> {
    fetched_at(db)?
        .map(|at| {
            at.parse().map_err(|e: jiff::Error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })
        })
        .transpose()
}

/// The host catalog: the fetched entries with the operator's laid over them.
// spec: PGCL#host-catalog
pub fn read(db: &Db) -> rusqlite::Result<HostCatalog> {
    let mut entries: BTreeMap<Key, HostEntry> = entries_of(db, "postgres_catalog_fetched")?
        .into_iter()
        .map(|(key, entry)| {
            (
                key,
                HostEntry {
                    entry,
                    source: Source::Fetched,
                },
            )
        })
        .collect();
    for (key, entry) in entries_of(db, "postgres_catalog_operator")? {
        let replaces = entries
            .get(&key)
            .filter(|e| e.source == Source::Fetched)
            .map(|e| e.entry.image.clone());
        entries.insert(
            key,
            HostEntry {
                entry,
                source: Source::Operator { replaces },
            },
        );
    }
    Ok(HostCatalog {
        fetched_at: fetched_at(db)?,
        // spec: PGM#host-catalog
        // A key orders by major, then kind, then name.
        entries: entries.into_values().collect(),
    })
}

/// Replace the fetched catalog with `entries`, fetched at `fetched_at`, in one
/// step.
// spec: PGCL#fetching-the-catalog
pub fn replace_fetched(db: &Db, entries: &[Entry], fetched_at: &str) -> rusqlite::Result<()> {
    db.atomically(|db| {
        db.conn
            .execute("DELETE FROM postgres_catalog_fetched", [])?;
        for entry in entries {
            insert(db, "postgres_catalog_fetched", entry)?;
        }
        db.conn.execute(
            "INSERT INTO postgres_catalog_state (id, fetched_at) VALUES (1, ?1) \
             ON CONFLICT(id) DO UPDATE SET fetched_at = excluded.fetched_at",
            [fetched_at],
        )?;
        Ok(())
    })
}

fn insert(db: &Db, table: &str, entry: &Entry) -> rusqlite::Result<()> {
    db.conn.execute(
        &format!(
            "INSERT INTO {table} ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(kind, major, name) DO UPDATE SET \
             image = excluded.image, library_dirs = excluded.library_dirs, env = excluded.env"
        ),
        params![
            entry.key.kind.as_str(),
            entry.key.major,
            entry.key.stored_name(),
            entry.image,
            to_json(&entry.library_dirs),
            to_json(&entry.env),
        ],
    )?;
    Ok(())
}

/// The fetched entry under `key`, if any.
pub fn fetched(db: &Db, key: &Key) -> rusqlite::Result<Option<Entry>> {
    db.conn
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM postgres_catalog_fetched \
                 WHERE kind = ?1 AND major = ?2 AND name = ?3"
            ),
            params![key.kind.as_str(), key.major, key.stored_name()],
            from_row,
        )
        .optional()
}

/// Add an operator's entry, replacing the operator's entry of the same key.
// spec: PGCL#fetching-the-catalog
pub fn put_operator(db: &Db, entry: &Entry) -> rusqlite::Result<()> {
    insert(db, "postgres_catalog_operator", entry)
}

/// Remove the operator's entry under `key`. `false` where there is none.
// spec: PGCL#fetching-the-catalog
pub fn remove_operator(db: &Db, key: &Key) -> rusqlite::Result<bool> {
    let removed = db.conn.execute(
        "DELETE FROM postgres_catalog_operator WHERE kind = ?1 AND major = ?2 AND name = ?3",
        params![key.kind.as_str(), key.major, key.stored_name()],
    )?;
    Ok(removed == 1)
}

/// The PostgreSQL version an image's tag gives, as `(major, minor)`.
///
/// CloudNativePG tags its images with the full version first
/// (`18.7-202612070809-minimal-trixie`), as the official images do (`18.7`,
/// `18.7-trixie`). A tag that does not begin `<major>.<minor>`, and a reference
/// with no tag, give none: the version is then unknown, never a guess.
// spec: PGCL#images
pub fn tagged_version(image: &str) -> Option<(u32, u32)> {
    let name_tag = image.split_once('@').map_or(image, |(left, _)| left);
    let last = name_tag.rsplit('/').next()?;
    let (_, tag) = last.split_once(':')?;
    let version = tag.split('-').next()?;
    parse_version(version)
}

/// A PostgreSQL version, `major.minor`, as `(major, minor)`. Anything else,
/// such as a beta's `19beta1`, is none.
pub fn parse_version(version: &str) -> Option<(u32, u32)> {
    let (major, minor) = version.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(major) || !digits(minor) {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Whether a cluster whose base image runs `version` is behind `catalog`'s
/// image for its major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Behind {
    /// The catalog's image carries this later version.
    By(String),
    UpToDate,
    /// Either version could not be determined.
    Unknown,
}

// spec: PGCL#images
pub fn behind(catalog: &HostCatalog, major: u32, version: Option<&str>) -> Behind {
    // A version of another major than the cluster's is no reading of it.
    let Some(current) = version.and_then(parse_version).filter(|v| v.0 == major) else {
        return Behind::Unknown;
    };
    let Some(latest) = catalog
        .base_image(major)
        .and_then(|e| tagged_version(&e.image))
        .filter(|v| v.0 == major)
    else {
        return Behind::Unknown;
    };
    if latest > current {
        Behind::By(format!("{}.{}", latest.0, latest.1))
    } else {
        Behind::UpToDate
    }
}

#[cfg(test)]
mod tests;
