//! The extension images a cluster runs with.
//!
//! An extension image supplies each extension whose control file it holds. A
//! cluster runs every extension image that supplies an extension some
//! database on it holds or a mapped database declares, and that its base image
//! does not hold, with each image mounted under [`MOUNT_ROOT`].

use std::collections::{BTreeMap, BTreeSet};

use super::{
    catalog,
    clusters::{ClusterRecord, RunningImage},
};
use crate::{
    runtime::db::Db,
    system::types::{ContainerSpec, ExecOutput, Mount, MountSource},
};

/// The directory extension images are mounted under, each in a directory of
/// its own name.
// spec: PGCL#extensions
pub const MOUNT_ROOT: &str = "/extensions";

/// Where an extension image keeps its control files, relative to its root.
pub const IMAGE_CONTROL_DIR: &str = "share/extension";

/// Where an extension image keeps the data its control files name, relative
/// to its root: the directory PostgreSQL's control path takes.
pub const IMAGE_SHARE_DIR: &str = "share";

/// Where a base image of major version `major` keeps its control files.
pub fn base_control_dir(major: u32) -> String {
    format!("/usr/share/postgresql/{major}/extension")
}

/// Where `image` is mounted in the cluster's container.
// spec: PGCL#extensions
pub fn mount_point(image: &RunningImage) -> String {
    format!("{MOUNT_ROOT}/{}", image.name)
}

/// The external volume that carries the `index`th of the cluster's images
/// in its definition.
pub fn volume_name(index: usize) -> String {
    format!("ext{}", index + 1)
}

/// The text of `value` with the mount point written where it holds
/// `${image_root}`.
fn rendered(value: &str, image: &RunningImage) -> String {
    value.replace("${image_root}", &mount_point(image))
}

/// The value of PostgreSQL's `extension_control_path` for `images`, where
/// there are any.
// spec: PGCL#extensions
pub fn control_path(images: &[RunningImage]) -> Option<String> {
    (!images.is_empty()).then(|| {
        let mut dirs: Vec<String> = images
            .iter()
            .map(|image| format!("{}/{IMAGE_SHARE_DIR}", mount_point(image)))
            .collect();
        dirs.push("$system".to_owned());
        dirs.join(":")
    })
}

/// The directories of `images`' libraries, each under its image's mount
/// point.
fn library_dirs(images: &[RunningImage]) -> Vec<String> {
    images
        .iter()
        .flat_map(|image| {
            let root = mount_point(image);
            image
                .library_dirs
                .iter()
                .map(move |dir| format!("{root}/{dir}"))
        })
        .collect()
}

/// The value of PostgreSQL's `dynamic_library_path` for `images`, where there
/// are any.
// spec: PGCL#extensions
pub fn library_path(images: &[RunningImage]) -> Option<String> {
    let mut dirs = library_dirs(images);
    if dirs.is_empty() {
        return None;
    }
    dirs.push("$libdir".to_owned());
    Some(dirs.join(":"))
}

/// Two extension images that set one variable to different values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvConflict {
    pub variable: String,
    pub first: (String, String),
    pub second: (String, String),
}

impl std::fmt::Display for EnvConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "extension images {} and {} set {} to different values ({:?} and {:?})",
            self.first.0, self.second.0, self.variable, self.first.1, self.second.1
        )
    }
}

/// The environment `images` set, each value with its image's mount point
/// written where it holds `${image_root}`, and the library search path the
/// images' library directories make.
///
/// Two images that set one variable to different values are a conflict.
// spec: PGCL#extensions
pub fn environment(images: &[RunningImage]) -> Result<BTreeMap<String, String>, EnvConflict> {
    let mut env: BTreeMap<String, (String, String)> = BTreeMap::new();
    for image in images {
        for (variable, value) in &image.env {
            let value = rendered(value, image);
            match env.get(variable) {
                Some((first, held)) if *held != value => {
                    return Err(EnvConflict {
                        variable: variable.clone(),
                        first: (first.clone(), held.clone()),
                        second: (image.name.clone(), value),
                    });
                }
                Some(_) => {}
                None => {
                    env.insert(variable.clone(), (image.name.clone(), value));
                }
            }
        }
    }
    let mut env: BTreeMap<String, String> =
        env.into_iter().map(|(k, (_, value))| (k, value)).collect();
    let dirs = library_dirs(images);
    if !dirs.is_empty() {
        env.entry("LD_LIBRARY_PATH".to_owned())
            .or_insert_with(|| dirs.join(":"));
    }
    Ok(env)
}

/// An entry of the host catalog and the extensions its image supplies.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub entry: catalog::Entry,
    pub supplies: BTreeSet<String>,
}

/// The extension images a cluster is to run, and what none supplies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub images: Vec<RunningImage>,
    /// The extensions needed that neither the base image nor any candidate
    /// supplies.
    pub missing: BTreeSet<String>,
}

/// The images that supply each of `needed` that `base` does not, taken from
/// `candidates` in the order of their names, each extension from the first
/// that supplies it.
// spec: PGCL#extensions
pub fn plan(needed: &BTreeSet<String>, base: &BTreeSet<String>, candidates: &[Candidate]) -> Plan {
    let mut ordered: Vec<&Candidate> = candidates.iter().collect();
    ordered.sort_by(|a, b| a.entry.key.name.cmp(&b.entry.key.name));
    let mut chosen: BTreeMap<String, RunningImage> = BTreeMap::new();
    let mut missing = BTreeSet::new();
    for extension in needed.difference(base) {
        match ordered.iter().find(|c| c.supplies.contains(extension)) {
            Some(candidate) => {
                let name = candidate.entry.key.name.clone().unwrap_or_default();
                chosen.entry(name.clone()).or_insert_with(|| RunningImage {
                    name,
                    image: candidate.entry.image.clone(),
                    supplies: candidate.supplies.iter().cloned().collect(),
                    library_dirs: candidate.entry.library_dirs.clone(),
                    env: candidate.entry.env.clone(),
                });
            }
            None => {
                missing.insert(extension.clone());
            }
        }
    }
    Plan {
        images: chosen.into_values().collect(),
        missing,
    }
}

/// The extensions `record`'s cluster runs with an extension image for.
pub fn supplied(record: &ClusterRecord) -> BTreeSet<String> {
    record
        .extension_images
        .iter()
        .flat_map(|image| image.supplies.iter().cloned())
        .collect()
}

/// The container that lists the control files under `dir` of `image`'s root,
/// or of the runner image's own filesystem where `image` is `None`.
// spec: PGCL#extensions
pub fn list_spec(runner: &str, image: Option<&str>, dir: &str) -> ContainerSpec {
    let (mounts, path) = match image {
        Some(image) => (
            vec![Mount {
                source: MountSource::Image(image.to_owned()),
                target: "/ext".to_owned(),
                read_only: true,
                volume: None,
            }],
            format!("/ext/{dir}"),
        ),
        None => (Vec::new(), dir.to_owned()),
    };
    let mut spec = super::image::probe_spec(runner);
    spec.name = format!(
        "seedling-postgres-extensions-{}",
        uuid::Uuid::new_v4().simple()
    );
    spec.entrypoint = vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        "ls -1 -- \"$0\"".to_owned(),
        path,
    ];
    spec.mounts = mounts;
    spec
}

/// The extensions a listing of control files names.
pub fn parse_listing(output: &ExecOutput) -> Result<BTreeSet<String>, String> {
    if output.exit_code != 0 {
        return Err(format!(
            "listing control files exited {}: {}",
            output.exit_code,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().strip_suffix(".control"))
        .map(str::to_owned)
        .collect())
}

/// The extensions recorded for `image`, where they have been read from the
/// local copy that has the id `image_id` (`None` where there is no local
/// copy).
pub fn indexed(
    db: &Db,
    image: &str,
    image_id: Option<&str>,
) -> rusqlite::Result<Option<BTreeSet<String>>> {
    use rusqlite::OptionalExtension as _;
    let text: Option<String> = db
        .conn
        .query_row(
            "SELECT extensions FROM postgres_extension_index \
             WHERE image = ?1 AND image_id IS ?2",
            rusqlite::params![image, image_id],
            |row| row.get(0),
        )
        .optional()?;
    text.map(|text| {
        serde_json::from_str(&text).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })
    })
    .transpose()
}

/// Record the extensions `image` holds, as read from its local copy with the
/// id `image_id`.
pub fn index(
    db: &Db,
    image: &str,
    image_id: Option<&str>,
    extensions: &BTreeSet<String>,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO postgres_extension_index (image, image_id, extensions) VALUES (?1, ?2, ?3) \
         ON CONFLICT (image) DO UPDATE SET \
             image_id = excluded.image_id, extensions = excluded.extensions",
        rusqlite::params![
            image,
            image_id,
            serde_json::to_string(extensions).expect("a set of names serialises")
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
