//! Taking away the views of apps' volumes that runs stage, and those that a
//! run could not have taken away.
//!
//! - **Back-off source.** What cannot be taken away is tried again from the
//!   scheduler's pass, waiting from a minute to an hour between tries of each
//!   app backup's, and is never given up on.
//! - **Transient or fatal.** Every failure is transient: a view held open by
//!   something still reading it goes once that ends, and an operator can
//!   remove what holds up any other.
//! - **Exit reporting.** Each failure is logged and held as the app backup's
//!   `backup_view_left` fault, which clears once nothing of it is left. A
//!   restart goes by those faults as well as by what is in the staging folder,
//!   so one whose views have gone meanwhile clears.

use std::{collections::BTreeSet, path::Path, sync::Arc};

use seedling_protocol::names::AppName;
use tokio::time::Instant;

use super::{
    BACKOFF_BASE, BACKOFF_CAP, BackupSource, Backups, freeze,
    staging::{APPS, Stage, entries},
};
use crate::runtime::{
    canopy::seedling_app,
    faults::{self, BACKUP_VIEW_LEFT, FaultScope},
    retry::Backoff,
};

/// Views of one app backup's that could not be taken away.
pub(super) struct Left {
    backoff: Backoff,
    pub retry_at: Instant,
    /// Held while they are being tried again, which a run of the app backup
    /// waits for the end of.
    pub trying: Arc<tokio::sync::Mutex<()>>,
}

/// The app backup staged at `<app>/<backup_type>`. The names are as they were
/// found, since all they have to do is lead back to that folder.
fn staged_at(app: &str, backup_type: &str) -> BackupSource {
    BackupSource::App {
        app: AppName::new_unchecked(app),
        backup_type: backup_type.to_owned(),
    }
}

/// The app backups with a folder in `apps`.
fn staged_in(apps: &Path) -> BTreeSet<BackupSource> {
    let mut staged = BTreeSet::new();
    for app in entries(apps).into_iter().flatten().flatten() {
        for backup in entries(&app.path()).into_iter().flatten().flatten() {
            match (app.file_name().to_str(), backup.file_name().to_str()) {
                (Some(app), Some(backup_type)) => {
                    staged.insert(staged_at(app, backup_type));
                }
                _ => tracing::error!(
                    "left {} in the backup staging folder, as no app backup has such a name",
                    backup.path().display()
                ),
            }
        }
    }
    staged
}

impl Backups {
    // spec: BKP#freezing-app-volumes
    /// Take away the views of apps' volumes left in the staging folder, and
    /// clear the faults of those that have gone since they were filed. To be
    /// done before any run starts.
    pub(super) async fn sweep_views(&self) {
        let apps = self.paths.staging.join(APPS);
        let mut left = staged_in(&apps);
        let held = self.db.call(|db| {
            let scope = FaultScope::AppKind(seedling_app(), BACKUP_VIEW_LEFT.to_owned());
            faults::list_active_faults_in_scope(db, &scope)
        });
        match held {
            Ok(held) => left.extend(held.iter().filter_map(|fault| {
                let (app, backup_type) = fault.subject.split_once('/')?;
                Some(staged_at(app, backup_type))
            })),
            Err(e) => {
                tracing::error!("cannot read which backups left views of volumes behind: {e}")
            }
        }
        for source in left {
            self.clear_views(&source, &Stage::new(&self.paths.staging, &source).dir)
                .await;
        }
        for app in entries(&apps).into_iter().flatten().flatten() {
            let _ = std::fs::remove_dir(app.path());
        }
        let _ = std::fs::remove_dir(&apps);
    }

    // spec: BKP#freezing-app-volumes
    /// Try again to take away the views that could not be, of each app backup
    /// whose wait is over.
    pub(super) async fn retry_views_left(&self) {
        let now = Instant::now();
        let due: Vec<_> = {
            let live = self.live.lock();
            let due = live.left.iter().filter(|(_, left)| left.retry_at <= now);
            due.map(|(source, _)| source.clone()).collect()
        };
        for source in due {
            let _trying = {
                let live = self.live.lock();
                // A run already in progress takes them away as it ends, and
                // one that starts from here on waits for this try to be over.
                if live.runs.contains_key(&source) {
                    continue;
                }
                let Some(left) = live.left.get(&source) else {
                    continue;
                };
                let Ok(trying) = Arc::clone(&left.trying).try_lock_owned() else {
                    continue;
                };
                trying
            };
            self.clear_views(&source, &Stage::new(&self.paths.staging, &source).dir)
                .await;
        }
    }

    // spec: BKP#freezing-app-volumes
    /// Wait for a try at taking away what an earlier run of `source` left to
    /// be over. No other begins while a run of `source` is in progress.
    pub(super) async fn views_settled(&self, source: &BackupSource) {
        let trying = {
            let live = self.live.lock();
            live.left.get(source).map(|left| Arc::clone(&left.trying))
        };
        if let Some(trying) = trying {
            drop(trying.lock().await);
        }
    }

    // spec: BKP#freezing-app-volumes
    /// Take away the views in `dir`, the staged folder of `source`.
    pub(super) async fn clear_views(&self, source: &BackupSource, dir: &Path) {
        let cleared = freeze::clear(&self.volumes, dir).await;
        self.note_views(source, cleared);
    }

    // spec: BKP#freezing-app-volumes
    /// Act on a try at taking away what runs of `source` left having come to
    /// `cleared`: bring its fault into line, and have it tried again if
    /// anything is left, or if the fault could not be cleared.
    pub(super) fn note_views(&self, source: &BackupSource, cleared: Result<(), String>) {
        let BackupSource::App { app, backup_type } = source else {
            return;
        };
        // spec: FLT#reporting-faults
        let subject = format!("{app}/{backup_type}");
        let settled = self.db.call(move |db| match cleared {
            Ok(()) => faults::clear_backup_view_left(db, &subject),
            Err(why) => {
                faults::hold_backup_view_left(db, &subject, &why);
                false
            }
        });
        let mut live = self.live.lock();
        if settled {
            live.left.remove(source);
            return;
        }
        let now = Instant::now();
        let left = live.left.entry(source.clone()).or_insert_with(|| Left {
            backoff: Backoff::new(BACKOFF_BASE, BACKOFF_CAP),
            retry_at: now,
            trying: Arc::default(),
        });
        left.retry_at = now + left.backoff.failed();
    }
}
