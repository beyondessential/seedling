//! Putting what a type holds where kopia can read it, for one run.

use std::path::{Path, PathBuf};

use jiff::Timestamp;

use super::{Backups, OwnType, config, logs};
use crate::runtime::private_files;

/// What a run snapshots, and what it knew when it froze it.
pub(super) struct Staged {
    /// The directory to snapshot.
    pub source: PathBuf,
    /// The moment what is snapshotted was frozen.
    pub taken_at: Timestamp,
    /// For the configuration, the value of the change counter in the view it
    /// was read from.
    pub config_seq: Option<i64>,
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
        match ty {
            OwnType::Config => {
                let root = self.paths.staging.clone();
                let dir = root.join(ty.as_str());
                let cipher = std::sync::Arc::clone(&self.cipher);
                let clock = std::sync::Arc::clone(&self.clock);
                self.db.call(move |db| {
                    private_files::create_private_dir_all(&root)
                        .map_err(|e| format!("cannot make {}: {e}", root.display()))?;
                    remove(&dir)
                        .map_err(|e| format!("cannot clear {}: {e}", dir.display()))?;
                    private_files::create_private_dir_all(&dir)
                        .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
                    // Removed on every way out, including this one failing.
                    let guard = Cleanup(dir.clone());
                    let taken_at = clock();
                    let exported = config::export(db, &cipher, &dir).map_err(|e| e.to_string())?;
                    Ok::<_, String>(Staged {
                        source: dir,
                        taken_at,
                        config_seq: Some(exported.change_seq),
                        _guard: Some(guard),
                    })
                })
            }
            OwnType::Logs => {
                logs::check(&self.paths.logs)?;
                Ok(Staged {
                    source: self.paths.logs.clone(),
                    taken_at: self.now(),
                    config_seq: None,
                    _guard: None,
                })
            }
        }
    }
}
