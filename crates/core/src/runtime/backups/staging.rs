//! Putting what a type holds where kopia can read it, for one run.

use std::path::{Path, PathBuf};

use jiff::Timestamp;

use super::{Backups, OwnType, config, connections, journal::Seal, logs};
use crate::runtime::private_files;

/// What a run snapshots, and what it knew when it froze it.
pub(super) struct Staged {
    /// The staged directory to snapshot.
    pub source: PathBuf,
    /// The moment what is snapshotted was frozen.
    pub taken_at: Timestamp,
    /// For the configuration, the value of the change counter in the view it
    /// was read from.
    pub config_seq: Option<i64>,
    /// For the logs, the journal log segments the run holds.
    pub seal: Option<Seal>,
    /// For the logs, the entries of the mesh connection log the run holds,
    /// unless it was left out.
    pub connections: Option<connections::Holds>,
    _guard: Cleanup,
}

/// Removes a staged folder when the run that made it is over, however it
/// ended, including by being dropped.
pub(super) struct Cleanup(PathBuf);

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

impl Backups {
    // spec: BKP#configuration-secrets
    /// Remove whatever a run that did not get to end left in the staging
    /// folder.
    pub fn sweep_staging(&self) {
        let entries = match std::fs::read_dir(&self.paths.staging) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                tracing::error!(
                    "cannot read the backup staging folder {}: {e}",
                    self.paths.staging.display()
                );
                return;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let removed = match entry.file_type() {
                Ok(t) if t.is_dir() => remove(&path),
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

    // spec: BKP#running-a-backup
    /// Freeze what `ty` holds and put it where it is snapshotted from, or say
    /// why that cannot be done.
    pub(super) async fn stage(&self, ty: OwnType) -> Result<Staged, String> {
        let root = &self.paths.staging;
        // At a fixed place, so every run of the type files its snapshot under
        // one source.
        // spec: BKP#snapshot-identity
        let dir = root.join(ty.as_str());
        private_files::create_private_dir_all(root)
            .map_err(|e| format!("cannot make {}: {e}", root.display()))?;
        remove(&dir).map_err(|e| format!("cannot clear {}: {e}", dir.display()))?;
        private_files::create_private_dir_all(&dir)
            .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
        // Removed on every way out, including this one failing.
        let guard = Cleanup(dir.clone());
        let mut connections = None;
        let (taken_at, config_seq, seal, guard) = match ty {
            OwnType::Config => {
                let clock = std::sync::Arc::clone(&self.clock);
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
                let cipher = std::sync::Arc::clone(&self.cipher);
                let (guard, ()) = off_executor(guard, move |dir| {
                    export.write(&cipher, dir).map_err(|e| e.to_string())
                })
                .await?;
                (taken_at, Some(config_seq), None, guard)
            }
            OwnType::Logs => {
                let taken_at = self.now();
                let audit_log = self.paths.audit_log.clone();
                let journal = std::sync::Arc::clone(&self.journal);
                let (guard, seal) =
                    off_executor(guard, move |dir| logs::stage(&audit_log, &journal, dir)).await?;
                let (guard, held) = connections::stage(&self.mesh, guard).await?;
                connections = held;
                (taken_at, None, Some(seal), guard)
            }
        };
        Ok(Staged {
            source: dir,
            taken_at,
            config_seq,
            seal,
            connections,
            _guard: guard,
        })
    }
}

/// Fill the staged folder `guard` holds with `fill` on a blocking thread, as
/// decrypting and copying can take long enough to hold up other tasks.
///
/// The guard goes with the work, so a run dropped while it is under way still
/// has the folder removed, once the work stops writing into it.
pub(super) async fn off_executor<T: Send + 'static>(
    guard: Cleanup,
    fill: impl FnOnce(&Path) -> Result<T, String> + Send + 'static,
) -> Result<(Cleanup, T), String> {
    tokio::task::spawn_blocking(move || fill(&guard.0).map(|value| (guard, value)))
        .await
        .map_err(|e| format!("staging stopped: {e}"))?
}
