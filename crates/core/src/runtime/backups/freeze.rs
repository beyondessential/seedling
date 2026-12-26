//! Putting the volumes an app backup covers where kopia can read them, without
//! copying them.
//!
//! Each volume is given a view in the run's staged folder: a read-only
//! snapshot where every volume the backup covers can be snapshotted, and
//! otherwise a read-only mount of the volume itself. A view is only ever taken
//! away by [`VolumeStore::remove_view`], and never by deleting what is in it.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use jiff::Timestamp;
use seedling_protocol::names::{AppName, ExternalVolumeName, VolumeRef};

use super::{Backups, staging::Stage};
use crate::{
    defs::backup::BackupDef,
    runtime::{
        db::Db,
        external_volume_mappings,
        identity::VolumeName,
        private_files,
        site_volumes::{self, SiteVolumeKind},
    },
    system::volume_store::{VolumeStore, owned_dir_async},
};

/// The folders of a snapshot, holding the app's own volumes and its external
/// ones.
// spec: BKP#app-backup-contents
const FOLDERS: [&str; 2] = ["volumes", "external"];

/// A volume a backup covers, and where it is.
struct Covered {
    /// Its place in the snapshot.
    within: PathBuf,
    /// Where it is stored.
    stored: PathBuf,
    /// How an operator knows it.
    named: String,
}

/// Where what the external volume `name` of `app` is mapped to is stored, or
/// why it cannot be backed up.
// spec: BKP#app-backup-contents
fn external_path(
    db: &Db,
    volumes: &VolumeStore,
    app: &AppName,
    name: &str,
) -> Result<PathBuf, String> {
    let external = ExternalVolumeName::new_unchecked(name);
    let mapping = external_volume_mappings::get(db, app, &external)
        .map_err(|e| format!("cannot read what external volume {name} is mapped to: {e}"))?
        .ok_or_else(|| format!("external volume {name} is not mapped to anything"))?;
    match mapping.target {
        VolumeRef::App { app, volume } => {
            Ok(volumes.path(&VolumeName::for_app(app.as_str(), volume.as_str())))
        }
        VolumeRef::Site { name: site } => {
            let found = site_volumes::get(db, &site)
                .map_err(|e| {
                    format!("cannot read site volume {site}, which external volume {name} is mapped to: {e}")
                })?
                .ok_or_else(|| {
                    format!("external volume {name} is mapped to site volume {site}, which does not exist")
                })?;
            match found.kind {
                SiteVolumeKind::Managed | SiteVolumeKind::Snapshot { .. } => {
                    Ok(volumes.site_path(site.as_str()))
                }
                SiteVolumeKind::Bind { .. } => Err(format!(
                    "external volume {name} is mapped to site volume {site}, a bind of a path on the host, which is the operator's to back up"
                )),
            }
        }
    }
}

/// Where each volume `covers` names is stored.
fn resolve(
    db: &Db,
    volumes: &VolumeStore,
    app: &AppName,
    covers: &BackupDef,
) -> Result<Vec<Covered>, String> {
    let [own, external] = FOLDERS.map(Path::new);
    let mut resolved = Vec::new();
    for name in &covers.volumes {
        resolved.push(Covered {
            within: own.join(name),
            stored: volumes.path(&VolumeName::for_app(app.as_str(), name)),
            named: format!("volume {name}"),
        });
    }
    for name in &covers.external_volumes {
        resolved.push(Covered {
            within: external.join(name),
            stored: external_path(db, volumes, app, name)?,
            named: format!("external volume {name}"),
        });
    }
    Ok(resolved)
}

/// Make a view of each of `covered` in `dir`, and say when they were frozen,
/// or `None` where they are read live.
// spec: BKP#freezing-app-volumes
async fn view(
    volumes: &VolumeStore,
    clock: &super::Clock,
    covered: &[Covered],
    dir: &Path,
) -> Result<Option<Timestamp>, String> {
    let mut snapshottable = true;
    for volume in covered {
        match owned_dir_async(&volume.stored).await {
            Ok(true) => {}
            Ok(false) => return Err(format!("{} has nothing on disk", volume.named)),
            Err(e) => return Err(format!("cannot read {}: {e}", volume.named)),
        }
        snapshottable = snapshottable
            && volumes
                .is_snapshottable(&volume.stored)
                .await
                .map_err(|e| format!("cannot tell how {} is stored: {e}", volume.named))?;
    }

    clear(volumes, dir).await?;
    for made in [dir.to_path_buf()]
        .into_iter()
        .chain(FOLDERS.map(|folder| dir.join(folder)))
    {
        private_files::create_private_dir_all(&made)
            .map_err(|e| format!("cannot make {}: {e}", made.display()))?;
    }
    let taken_at = snapshottable.then(|| clock());
    for volume in covered {
        let dest = dir.join(&volume.within);
        if snapshottable {
            volumes
                .snapshot_view(&volume.stored, &dest)
                .await
                .map_err(|e| format!("cannot snapshot {}: {e}", volume.named))?;
        } else {
            volumes
                .live_view(&volume.stored, &dest)
                .await
                .map_err(|e| format!("cannot mount {} to read it: {e}", volume.named))?;
        }
    }
    Ok(taken_at)
}

fn unless_absent(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Take away every view in the staged folder `dir`, and the folder.
///
/// Whatever cannot be taken away is left as it is, with the folders above it,
/// and named by the error.
// spec: BKP#freezing-app-volumes
pub(super) async fn clear(volumes: &VolumeStore, dir: &Path) -> Result<(), String> {
    let mut left = Vec::new();
    for folder in FOLDERS.map(|folder| dir.join(folder)) {
        let mut entries = match tokio::fs::read_dir(&folder).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                left.push(format!("{}: {e}", folder.display()));
                continue;
            }
        };
        // Listed in full before any is removed, since removing entries from a
        // directory still being read can make the reading miss others.
        let mut views = Vec::new();
        loop {
            match entries.next_entry().await {
                Ok(Some(entry)) => views.push(entry.path()),
                Ok(None) => break,
                Err(e) => {
                    left.push(format!("{}: {e}", folder.display()));
                    break;
                }
            }
        }
        for path in views {
            if let Err(e) = volumes.remove_view(&path).await {
                left.push(format!("{}: {e}", path.display()));
            }
        }
        if left.is_empty()
            && let Err(e) = unless_absent(tokio::fs::remove_dir(&folder).await)
        {
            left.push(format!("{}: {e}", folder.display()));
        }
    }
    if left.is_empty()
        && let Err(e) = unless_absent(tokio::fs::remove_dir(dir).await)
    {
        left.push(format!("{}: {e}", dir.display()));
    }
    if left.is_empty() {
        Ok(())
    } else {
        Err(format!("cannot clear {}", left.join("; ")))
    }
}

impl Backups {
    // spec: BKP#app-backup-contents
    // spec: BKP#freezing-app-volumes
    /// Make a view of each volume `covers` names in the staged folder, and say
    /// when they were frozen, or `None` where they are read live.
    pub(super) async fn freeze(
        &self,
        app: &AppName,
        covers: &BackupDef,
        stage: &Stage,
    ) -> Result<Option<Timestamp>, String> {
        let covered = self.db.call({
            let (volumes, app, covers) = (Arc::clone(&self.volumes), app.clone(), covers.clone());
            move |db| resolve(db, &volumes, &app, &covers)
        })?;
        let filling = Arc::clone(&stage.filling).lock_owned().await;
        let (volumes, clock, dir) = (
            Arc::clone(&self.volumes),
            Arc::clone(&self.clock),
            stage.dir.clone(),
        );
        // On a task of its own, so that a run cut short part-way through does
        // not leave a snapshot or a mount being made while it is cleared.
        tokio::spawn(async move {
            let _filling = filling;
            view(&volumes, &clock, &covered, &dir).await
        })
        .await
        .map_err(|e| format!("freezing the volumes stopped: {e}"))?
    }
}
