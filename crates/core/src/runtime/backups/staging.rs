//! Putting what a source holds where kopia can read it, for one run.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use jiff::Timestamp;

use super::{BackupSource, Backups, OwnType, config, freeze, journal::Seal, logs};
use crate::{defs::backup::BackupDef, runtime::private_files};

/// The folder of the staging folder that app backups are staged beneath, each
/// at `<app>/<type>`.
// spec: BKP#snapshot-identity
const APPS: &str = "apps";

/// Where a run stages what it backs up.
pub(super) struct Stage {
    /// At a fixed place, so every run of the source files its snapshot under
    /// one snapshot source.
    // spec: BKP#snapshot-identity
    pub dir: PathBuf,
    /// Held while apps' volumes are being put into the folder, which goes on
    /// when the run is cut short, so that clearing it waits for that to stop.
    pub filling: Arc<tokio::sync::Mutex<()>>,
    /// Whether the folder holds views of apps' volumes, which are taken away
    /// one by one and never deleted as files.
    holds_volumes: bool,
}

impl Stage {
    pub fn new(root: &Path, source: &BackupSource) -> Self {
        let (dir, holds_volumes) = match source {
            BackupSource::Own(ty) => (root.join(ty.as_str()), false),
            BackupSource::App { app, backup_type } => {
                (root.join(APPS).join(app.as_str()).join(backup_type), true)
            }
        };
        Self {
            dir,
            filling: Arc::default(),
            holds_volumes,
        }
    }
}

/// What a run snapshots, and what it knew when it froze it.
pub(super) struct Staged {
    /// The staged directory to snapshot.
    pub source: PathBuf,
    /// The moment what is snapshotted was frozen, unless it is read live.
    pub taken_at: Option<Timestamp>,
    /// For the configuration, the value of the change counter in the view it
    /// was read from.
    pub config_seq: Option<i64>,
    /// For the logs, the journal log segments the run holds.
    pub seal: Option<Seal>,
    /// For an own type, what removes the folder. Views of apps' volumes are
    /// taken away by [`Backups::clear_stage`].
    _guard: Option<Cleanup>,
}

/// Removes a staged folder when the run that made it is over, however it
/// ended, including by being dropped.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    // spec: BKP#configuration-secrets
    fn drop(&mut self) {
        if let Err(e) = remove(&self.0) {
            tracing::error!(
                "cannot remove the staged backup at {}: {e}",
                self.0.display()
            );
        }
    }
}

fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn entries(dir: &Path) -> Option<std::fs::ReadDir> {
    match std::fs::read_dir(dir) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::error!(
                "cannot read the backup staging folder {}: {e}",
                dir.display()
            );
            None
        }
    }
}

impl Backups {
    // spec: BKP#configuration-secrets
    // spec: BKP#freezing-app-volumes
    /// Remove what a run that did not get to end left in the staging folder.
    /// To be done before any run starts.
    ///
    /// A folder no source of this version stages into is left where it is, as
    /// another version may have put views of volumes in it, and deleting what
    /// is in a view deletes the volume's own data.
    pub async fn sweep_staging(&self) {
        let Some(entries) = entries(&self.paths.staging) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name() == APPS {
                self.sweep_apps(&path).await;
                continue;
            }
            let removed = match entry.file_type() {
                Ok(t) if t.is_dir() => {
                    if entry
                        .file_name()
                        .to_str()
                        .and_then(OwnType::parse)
                        .is_none()
                    {
                        tracing::error!(
                            "left the unknown folder {} in the backup staging folder, as it may hold views of volumes",
                            path.display()
                        );
                        continue;
                    }
                    remove(&path)
                }
                _ => std::fs::remove_file(&path),
            };
            if let Err(e) = removed {
                tracing::error!(
                    "cannot remove the staged backup left at {}: {e}",
                    path.display()
                );
            }
        }
    }

    /// Take away the views of volumes left in the folders of app backups.
    async fn sweep_apps(&self, apps: &Path) {
        for app in entries(apps).into_iter().flatten().flatten() {
            for backup in entries(&app.path()).into_iter().flatten().flatten() {
                if let Err(e) = freeze::clear(&self.volumes, &backup.path()).await {
                    tracing::error!("a backup's view of an app's volumes was left behind: {e}");
                }
            }
            let _ = std::fs::remove_dir(app.path());
        }
        let _ = std::fs::remove_dir(apps);
    }

    // spec: BKP#freezing-app-volumes
    /// Take away the views of apps' volumes a run staged, once nothing more is
    /// being put there.
    pub(super) async fn clear_stage(&self, stage: &Stage) {
        if !stage.holds_volumes {
            return;
        }
        let _filled = stage.filling.lock().await;
        if let Err(e) = freeze::clear(&self.volumes, &stage.dir).await {
            tracing::error!("a backup's view of an app's volumes was not removed: {e}");
        }
    }

    // spec: BKP#running-a-backup
    /// Freeze what `source` holds and put it where it is snapshotted from, or
    /// say why that cannot be done.
    pub(super) async fn stage(
        &self,
        source: &BackupSource,
        covers: Option<&BackupDef>,
        stage: &Stage,
    ) -> Result<Staged, String> {
        match source {
            BackupSource::Own(ty) => self.stage_own(*ty, &stage.dir).await,
            BackupSource::App { app, .. } => {
                let covers = covers.ok_or("the volumes the backup covers are not known")?;
                let taken_at = self.freeze(app, covers, stage).await?;
                Ok(Staged {
                    source: stage.dir.clone(),
                    taken_at,
                    config_seq: None,
                    seal: None,
                    _guard: None,
                })
            }
        }
    }

    async fn stage_own(&self, ty: OwnType, dir: &Path) -> Result<Staged, String> {
        let root = &self.paths.staging;
        private_files::create_private_dir_all(root)
            .map_err(|e| format!("cannot make {}: {e}", root.display()))?;
        remove(dir).map_err(|e| format!("cannot clear {}: {e}", dir.display()))?;
        private_files::create_private_dir_all(dir)
            .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
        // Removed on every way out, including this one failing.
        let guard = Cleanup(dir.to_path_buf());
        let (taken_at, config_seq, seal, guard) = match ty {
            OwnType::Config => {
                let clock = Arc::clone(&self.clock);
                // Only the read is on the database thread: decrypting and
                // writing the files out would hold every other database user up
                // for as long as they took.
                let (taken_at, export) = self.db.call(move |db| {
                    let taken_at = clock();
                    config::read(db)
                        .map(|export| (taken_at, export))
                        .map_err(|e| e.to_string())
                })?;
                let config_seq = export.change_seq;
                let cipher = Arc::clone(&self.cipher);
                let (guard, ()) = off_executor(guard, move |dir| {
                    export.write(&cipher, dir).map_err(|e| e.to_string())
                })
                .await?;
                (taken_at, Some(config_seq), None, guard)
            }
            OwnType::Logs => {
                let taken_at = self.now();
                let audit_log = self.paths.audit_log.clone();
                let journal = Arc::clone(&self.journal);
                let (guard, seal) =
                    off_executor(guard, move |dir| logs::stage(&audit_log, &journal, dir)).await?;
                (taken_at, None, Some(seal), guard)
            }
        };
        Ok(Staged {
            source: dir.to_path_buf(),
            taken_at: Some(taken_at),
            config_seq,
            seal,
            _guard: Some(guard),
        })
    }
}

/// Fill the staged folder `guard` holds with `fill` on a blocking thread, as
/// decrypting and copying can take long enough to hold up other tasks.
///
/// The guard goes with the work, so a run dropped while it is under way still
/// has the folder removed, once the work stops writing into it.
async fn off_executor<T: Send + 'static>(
    guard: Cleanup,
    fill: impl FnOnce(&Path) -> Result<T, String> + Send + 'static,
) -> Result<(Cleanup, T), String> {
    tokio::task::spawn_blocking(move || fill(&guard.0).map(|value| (guard, value)))
        .await
        .map_err(|e| format!("staging stopped: {e}"))?
}
