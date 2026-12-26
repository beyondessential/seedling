//! The backups apps declare.

use std::path::PathBuf;

use seedling_protocol::names::{AppVolumeName, ExternalVolumeName, SiteVolumeName, VolumeRef};

use super::*;
use crate::{
    defs::backup::BackupDef,
    runtime::{
        external_volume_mappings::{self, ExternalVolumeMapping},
        identity::VolumeName,
        site_volumes::{self, SiteVolumeDef, SiteVolumeKind},
    },
    system::stub::UNKNOWN_STORAGE_COMPONENT,
};

fn app(name: &str) -> AppName {
    AppName::new_unchecked(name)
}

fn source(name: &str, backup_type: &str) -> BackupSource {
    BackupSource::App {
        app: app(name),
        backup_type: backup_type.to_owned(),
    }
}

fn covering(volumes: &[&str], external: &[&str]) -> BackupDef {
    let owned = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
    BackupDef {
        volumes: owned(volumes),
        external_volumes: owned(external),
    }
}

impl Harness {
    async fn snapshotting() -> Self {
        let harness = Self::storing(StubVolumeStorage::snapshotting(), "").await;
        harness.enrol(SERVER).await;
        harness
    }

    /// The app is registered, and in the `Installed` phase where `installed`.
    fn phase(&self, name: &str, installed: bool) {
        let name = name.to_owned();
        self.db.call(move |db| {
            db.conn
                .execute(
                    "INSERT INTO registered_apps (name, installed) VALUES (?1, ?2)
                     ON CONFLICT(name) DO UPDATE SET installed = excluded.installed",
                    rusqlite::params![name, installed],
                )
                .unwrap();
        });
    }

    /// The definition of `name` is replaced by one declaring `backups`.
    fn declare(&self, name: &str, backups: &[(&str, BackupDef)]) {
        let app = app(name);
        let backups = backups
            .iter()
            .map(|(ty, covered)| ((*ty).to_owned(), covered.clone()))
            .collect();
        self.db
            .call(move |db| declared::sync(db, &app, &backups).unwrap());
    }

    /// An installed app that backs its volume `data` up as `media`.
    async fn clinic(&self) -> PathBuf {
        self.phase("clinic", true);
        self.declare("clinic", &[("media", covering(&["data"], &[]))]);
        self.volume("clinic", "data", "photo").await
    }

    /// A volume of `app` holding the file `file`.
    async fn volume(&self, app: &str, name: &str, file: &str) -> PathBuf {
        let name = VolumeName::for_app(app, name);
        self.volumes.create(&name).await.unwrap();
        let path = self.volumes.path(&name);
        std::fs::write(path.join(file), "live").unwrap();
        path
    }

    fn map(&self, name: &str, external: &str, target: VolumeRef) {
        let mapping = ExternalVolumeMapping {
            app: app(name),
            external_name: ExternalVolumeName::new_unchecked(external),
            target,
            read_only: false,
        };
        self.db
            .call(move |db| external_volume_mappings::create(db, &mapping).unwrap());
    }

    fn site_volume(&self, name: &str, kind: SiteVolumeKind) -> VolumeRef {
        let def = SiteVolumeDef {
            name: SiteVolumeName::new_unchecked(name),
            kind,
            created_at: "2026-06-01T12:00:00Z".into(),
        };
        self.db
            .call(move |db| site_volumes::create(db, &def).unwrap());
        VolumeRef::Site {
            name: SiteVolumeName::new_unchecked(name),
        }
    }

    async fn run_app(&self, name: &str, backup_type: &str) {
        self.backups
            .run_now(backup_type, Some(&app(name)), None)
            .expect("the run starts");
        self.idle().await;
    }

    fn app_status(&self, name: &str, backup_type: &str) -> AppStatus {
        let apps = self.backups.status().unwrap().apps;
        apps.into_iter()
            .find(|a| a.app == app(name) && a.backup_type == backup_type)
            .unwrap_or_else(|| panic!("no backup {backup_type} of {name}"))
    }

    fn staged(&self, name: &str, backup_type: &str) -> PathBuf {
        self.paths.staging.join("apps").join(name).join(backup_type)
    }

    /// Something in the staged folder of `name`'s backup `media` that cannot be
    /// taken away until what is in it is, as a mount in use would be.
    fn stuck(&self, name: &str) -> Stuck {
        let view = self.staged(name, "media").join("volumes").join("stuck");
        std::fs::create_dir_all(&view).unwrap();
        std::fs::write(view.join("photo"), "live").unwrap();
        Stuck(view)
    }

    /// The subject and description of each `backup_view_left` fault.
    fn views_left(&self) -> Vec<(String, String)> {
        let scope = faults::FaultScope::AppKind(seedling_app(), faults::BACKUP_VIEW_LEFT.into());
        self.db.call(move |db| {
            let held = faults::list_active_faults_in_scope(db, &scope).unwrap();
            let held = held.into_iter().map(|f| (f.subject, f.description));
            held.collect()
        })
    }

    fn registered(&self) -> Vec<Value> {
        self.requests("/backup-capabilities")
            .into_iter()
            .map(|r| r["sources"].clone())
            .collect()
    }
}

/// What `running`, which is waiting its turn, is said to wait for.
fn waited_for(running: Option<Running>) -> Option<String> {
    let running = running.expect("a run is in progress");
    assert!(running.waiting);
    running.waiting_for.map(|source| match source.instance {
        Some(app) => format!("{} of {app}", source.backup_type),
        None => source.backup_type,
    })
}

struct Stuck(PathBuf);

impl Stuck {
    /// Nothing holds it any more.
    fn let_go(&self) {
        std::fs::remove_file(self.0.join("photo")).unwrap();
    }
}

// spec: BKP#registration
#[tokio::test(start_paused = true)]
async fn the_app_backups_are_registered_with_their_app_and_again_when_they_change() {
    let h = Harness::enrolled().await;
    h.phase("clinic", true);
    h.phase("never-installed", false);
    let backups = [
        ("media", covering(&["data"], &[])),
        ("tamanu-files", covering(&["data"], &[])),
    ];
    h.declare("clinic", &backups);
    h.declare("never-installed", &backups);
    h.backups.tick().await;
    h.backups.tick().await;
    let own = [
        json!({ "type": "seedling-config" }),
        json!({ "type": "seedling-logs" }),
    ];
    let with = |apps: &[Value]| json!([own.as_slice(), apps].concat());
    let media = json!({ "type": "media", "instance": "clinic" });
    let files = json!({ "type": "tamanu-files", "instance": "clinic" });
    assert_eq!(h.registered(), [with(&[media.clone(), files])]);

    h.declare("clinic", &backups[..1]);
    h.backups.tick().await;
    h.backups.tick().await;
    assert_eq!(h.registered().len(), 2);
    assert_eq!(h.registered()[1], with(&[media]));

    h.phase("clinic", false);
    h.backups.tick().await;
    assert_eq!(h.registered()[2], with(&[]));
}

// spec: BKP#registration
#[tokio::test(start_paused = true)]
async fn a_registration_whose_answer_is_lost_is_made_again_once_the_sources_are_back_as_they_were()
{
    let h = Harness::enrolled().await;
    h.phase("clinic", true);
    h.declare("clinic", &[("media", covering(&["data"], &[]))]);
    h.backups.tick().await;
    assert_eq!(h.registered().len(), 1);

    // Canopy may have taken this one though its answer never arrived.
    h.declare("clinic", &[]);
    h.answers.lock().capabilities = 500;
    h.backups.tick().await;
    assert_eq!(h.registered().len(), 2);

    // What is registered is now anyone's guess, so the sources going back to
    // the set that was registered before is still sent.
    h.declare("clinic", &[("media", covering(&["data"], &[]))]);
    h.answers.lock().capabilities = 200;
    h.advance(MINUTE).await;
    h.backups.tick().await;
    assert_eq!(h.registered().len(), 3);
    h.backups.tick().await;
    assert_eq!(h.registered().len(), 3, "taken, so no more");
}

// spec: BKP#registration
// spec: BKP#failure-fault
#[tokio::test(start_paused = true)]
async fn nothing_is_registered_or_cleared_while_the_app_backups_cannot_be_read() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.runner.then_snapshot(failing("no"));
    h.run_app("clinic", "media").await;
    h.db.call(|db| {
        db.conn
            .execute_batch("ALTER TABLE app_backups RENAME TO unreadable")
            .unwrap()
    });
    h.backups.tick().await;
    assert!(h.registered().is_empty());
    assert_eq!(h.faults().len(), 1);

    h.db.call(|db| {
        db.conn
            .execute_batch("ALTER TABLE unreadable RENAME TO app_backups")
            .unwrap()
    });
    h.backups.tick().await;
    assert_eq!(h.registered().len(), 1);
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn canopy_starts_the_app_backup_it_names_and_no_other() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    let listed = [
        source("clinic", "media").to_ref(),
        source("clinic", "undeclared").to_ref(),
        source("stranger", "media").to_ref(),
        source("Not An App Name", "media").to_ref(),
        source("clinic", POSTGRES_TYPE).to_ref(),
        source("clinic", "seedling-logs").to_ref(),
        named("media"),
        source("clinic", "media").to_ref(),
    ];
    h.backups.host_reported(&h.session(), &listed);
    h.idle().await;
    let started: Vec<_> = h.runner.started().into_iter().map(|i| i.source).collect();
    assert_eq!(started, [source("clinic", "media")]);
    let last = h.app_status("clinic", "media").last_run.unwrap();
    assert_eq!(
        (last.trigger, last.outcome),
        (Trigger::Canopy, Outcome::Success)
    );
    assert_eq!(h.requests("/backup-report")[0]["instance"], "clinic");
    assert_eq!(h.requests("/backup-report")[0]["type"], "media");
}

// spec: BKP#starting-a-run
// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn canopy_starts_nothing_while_the_sources_cannot_be_read_and_kept_reports_are_still_sent() {
    let h = Harness::enrolled().await;
    h.answers.lock().report = 503;
    h.ask(&["seedling-logs"]).await;
    let unsent = |h: &Harness| {
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .len()
    };
    assert_eq!((h.runner.started().len(), unsent(&h)), (1, 1));

    h.db.call(|db| {
        db.conn
            .execute_batch("ALTER TABLE app_backups RENAME TO unreadable")
            .unwrap()
    });
    h.answers.lock().report = 200;
    h.backups
        .host_reported(&h.session(), &[named("seedling-logs")]);
    h.until("the kept report was not sent", || unsent(&h) == 0)
        .await;
    h.idle().await;
    assert_eq!(h.runner.started().len(), 1);
}

// spec: BKPM#running-a-backup
#[tokio::test(start_paused = true)]
async fn an_operators_run_is_refused_for_what_is_not_an_app_backup() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    let run = |ty: &str, of: &str| h.backups.run_now(ty, Some(&app(of)), None);
    assert_eq!(
        run("undeclared", "clinic"),
        Err(OperatorRefusal::NotAnAppBackup)
    );
    assert_eq!(
        run("seedling-logs", "clinic"),
        Err(OperatorRefusal::NotAnAppBackup)
    );
    h.phase("clinic", false);
    assert_eq!(run("media", "clinic"), Err(OperatorRefusal::NotAnAppBackup));
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn two_apps_backups_of_one_type_are_in_progress_at_once_and_ones_back_off_is_its_own() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.phase("lab", true);
    h.declare("lab", &[("media", covering(&["data"], &[]))]);
    h.volume("lab", "data", "slide").await;
    let both = [
        source("clinic", "media").to_ref(),
        source("lab", "media").to_ref(),
    ];

    h.runner.holding();
    h.backups.host_reported(&h.session(), &both[..1]);
    h.runner.held().await;
    h.backups.host_reported(&h.session(), &both);
    let waiting = |app| {
        let running = h.app_status(app, "media").running;
        running.map(|run| run.waiting)
    };
    assert_eq!(waiting("clinic"), Some(false));
    assert_eq!(waiting("lab"), Some(true), "each source has a run");
    h.runner.release();
    h.runner.held().await;
    assert_eq!(h.runner.started().len(), 2);
    h.runner.release();
    h.idle().await;

    h.runner.then_snapshot(failing("no"));
    h.runner.holding();
    h.backups.host_reported(&h.session(), &both[..1]);
    h.runner.held().await;
    h.runner.release();
    h.idle().await;
    h.backups.host_reported(&h.session(), &both);
    h.runner.held().await;
    h.runner.release();
    h.idle().await;
    let last = h.runner.started().pop().unwrap().source;
    assert_eq!(h.runner.started().len(), 4);
    assert_eq!(last, source("lab", "media"));
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn waiting_runs_take_their_turns_in_the_order_they_were_started() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.phase("lab", true);
    h.declare("lab", &[("media", covering(&["data"], &[]))]);
    h.volume("lab", "data", "slide").await;
    h.runner.holding();
    let start = |backup_type: &str, name: Option<&str>| {
        h.backups
            .run_now(backup_type, name.map(app).as_ref(), None)
            .unwrap()
    };
    start("seedling-logs", None);
    h.runner.held().await;
    // Not the order of their names.
    start("media", Some("lab"));
    start("media", Some("clinic"));
    h.runner.release();
    h.runner.held().await;
    // Behind the one still waiting, whose source has had no turn yet.
    h.until("the first run did not end", || {
        h.status(OwnType::Logs).running.is_none()
    })
    .await;
    start("seedling-logs", None);
    for turn in 2..=3 {
        settled().await;
        assert_eq!(h.runner.started().len(), turn, "one run at a time");
        h.runner.release();
        h.runner.held().await;
    }
    h.runner.release();
    h.idle().await;
    let started: Vec<_> = h.runner.started().into_iter().map(|i| i.source).collect();
    assert_eq!(
        started,
        [
            OwnType::Logs.into(),
            source("lab", "media"),
            source("clinic", "media"),
            OwnType::Logs.into(),
        ]
    );
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn an_app_backups_back_off_survives_a_restart() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.runner.then_snapshot(failing("no"));
    h.run_app("clinic", "media").await;

    let restarted = h.restarted();
    let listed = [source("clinic", "media").to_ref()];
    restarted.host_reported(&h.session(), &listed);
    tokio::task::yield_now().await;
    assert_eq!(h.runner.started().len(), 1);
    let status = restarted.status().unwrap().apps.remove(0);
    assert!(status.retry_after.is_some());
    assert_eq!(status.last_run.unwrap().outcome, Outcome::Failure);

    h.advance(MINUTE).await;
    restarted.host_reported(&h.session(), &listed);
    h.until("no run started after the back-off", || {
        h.runner.started().len() == 2 && restarted.live.lock().runs.is_empty()
    })
    .await;
}

// spec: BKP#app-backup-contents
// spec: BKP#freezing-app-volumes
// spec: BKP#snapshot-identity
#[tokio::test(start_paused = true)]
async fn snapshottable_volumes_are_read_from_snapshots_taken_when_the_run_froze_them() {
    let h = Harness::snapshotting().await;
    let data = h.clinic().await;
    let managed = h.site_volume("shared", SiteVolumeKind::Managed);
    h.volumes.create_site("shared").await.unwrap();
    std::fs::write(h.volumes.site_path("shared").join("letter"), "live").unwrap();
    h.map("clinic", "letters", managed);
    let exported = h.volume("lab", "results", "blood").await;
    h.map(
        "clinic",
        "results",
        VolumeRef::App {
            app: app("lab"),
            volume: AppVolumeName::new_unchecked("results"),
        },
    );
    h.declare(
        "clinic",
        &[("media", covering(&["data"], &["letters", "results"]))],
    );

    let frozen_at = *h.now.lock();
    let seen = Arc::new(Mutex::new(Vec::new()));
    h.runner.inspecting({
        let (seen, data) = (Arc::clone(&seen), data.clone());
        move |source| {
            std::fs::write(data.join("photo"), "changed since").unwrap();
            *seen.lock() = tree(source);
        }
    });
    h.run_app("clinic", "media").await;
    let file = |name: &str| (name.to_owned(), "live".to_owned());
    assert_eq!(
        *seen.lock(),
        [
            file("external/letters/letter"),
            file("external/results/blood"),
            file("volumes/data/photo"),
        ]
    );

    let staged = h.staged("clinic", "media");
    assert_eq!(h.runner.sources(), std::slice::from_ref(&staged));
    assert!(staged.ends_with("apps/clinic/media"));
    assert!(!staged.exists(), "the snapshots go when the run ends");
    assert!(data.join("photo").exists() && exported.join("blood").exists());
    let last = h.app_status("clinic", "media").last_run.unwrap();
    assert_eq!(last.snapshot_taken_at, Some(frozen_at));
    assert!(h.requests("/backup-report")[0]["snapshot_taken_at"].is_string());
}

// spec: BKP#freezing-app-volumes
#[tokio::test(start_paused = true)]
async fn volumes_that_cannot_be_snapshotted_are_read_live_with_no_snapshot_moment() {
    for h in [Harness::enrolled().await, Harness::snapshotting().await] {
        let data = h.clinic().await;
        // Made as a plain directory whatever the store, so where the other
        // volume could be snapshotted, both are still read live.
        let plain = h.volumes.path(&VolumeName::for_app("clinic", "older"));
        std::fs::create_dir(&plain).unwrap();
        std::fs::write(plain.join("scan"), "live").unwrap();
        h.declare("clinic", &[("media", covering(&["data", "older"], &[]))]);

        let seen = Arc::new(Mutex::new(Vec::new()));
        h.runner.inspecting({
            let (seen, data) = (Arc::clone(&seen), data.clone());
            move |source| {
                std::fs::write(data.join("photo"), "changed since").unwrap();
                *seen.lock() = tree(source);
            }
        });
        h.run_app("clinic", "media").await;
        let file = |name: &str, body: &str| (name.to_owned(), body.to_owned());
        assert_eq!(
            *seen.lock(),
            [
                file("volumes/data/photo", "changed since"),
                file("volumes/older/scan", "live"),
            ]
        );
        assert!(!h.staged("clinic", "media").exists());
        assert!(data.join("photo").exists() && plain.join("scan").exists());
        let last = h.app_status("clinic", "media").last_run.unwrap();
        assert_eq!(last.outcome, Outcome::Success);
        assert_eq!(last.snapshot_taken_at, None);
        let report = &h.requests("/backup-report")[0];
        assert!(report.get("snapshot_taken_at").is_none_or(Value::is_null));
    }
}

// spec: BKP#freezing-app-volumes
#[tokio::test(start_paused = true)]
async fn a_volume_whose_storage_cannot_be_told_fails_the_run_rather_than_being_read_live() {
    let h = Harness::storing(StubVolumeStorage::snapshotting(), UNKNOWN_STORAGE_COMPONENT).await;
    h.enrol(SERVER).await;
    let data = h.clinic().await;
    h.run_app("clinic", "media").await;
    let last = h.app_status("clinic", "media").last_run.unwrap();
    assert_eq!(last.outcome, Outcome::Failure);
    let error = last.error.unwrap();
    assert!(error.contains("volume data"), "{error}");
    assert!(h.runner.sources().is_empty(), "nothing was read");
    assert!(!h.staged("clinic", "media").exists(), "no view was made");
    assert!(data.join("photo").exists());
}

// spec: BKP#app-backup-contents
#[tokio::test(start_paused = true)]
async fn a_volume_that_cannot_be_backed_up_fails_the_run_naming_it() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    let bind = h.site_volume(
        "nas",
        SiteVolumeKind::Bind {
            host_path: "/srv/nas".into(),
        },
    );
    h.map("clinic", "archive", bind);
    let managed = h.site_volume("gone", SiteVolumeKind::Managed);
    h.map("clinic", "missing", managed);
    for (covered, named) in [
        (covering(&["data"], &["unmapped"]), "unmapped"),
        (covering(&["data"], &["archive"]), "archive"),
        (covering(&["data"], &["missing"]), "missing"),
        (covering(&["data", "unmade"], &[]), "unmade"),
    ] {
        h.declare("clinic", &[("media", covered)]);
        h.run_app("clinic", "media").await;
        let last = h.app_status("clinic", "media").last_run.unwrap();
        assert_eq!(last.outcome, Outcome::Failure);
        let error = last.error.unwrap();
        assert!(error.contains(named), "{error}");
    }
    assert!(h.runner.sources().is_empty(), "nothing was snapshotted");
}

// spec: BKP#failure-fault
// spec: FLT#app-faults
#[tokio::test(start_paused = true)]
async fn a_failure_is_held_against_the_app_until_a_run_succeeds() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    for error in ["first", "second"] {
        h.runner.then_snapshot(failing(error));
        h.run_app("clinic", "media").await;
        assert_eq!(
            h.faults(),
            [("clinic".into(), "media".into(), error.to_owned())]
        );
    }
    h.backups.tick().await;
    assert_eq!(h.faults().len(), 1, "it is still an app backup");
    h.run_app("clinic", "media").await;
    assert!(h.faults().is_empty());
}

// spec: BKP#failure-fault
#[tokio::test(start_paused = true)]
async fn the_fault_clears_once_the_app_backup_is_gone_or_the_host_is_unenrolled() {
    let gone: [fn(&Harness); 2] = [|h| h.phase("clinic", false), |h| h.declare("clinic", &[])];
    for go in gone {
        let h = Harness::enrolled().await;
        h.clinic().await;
        h.runner.then_snapshot(failing("no"));
        h.run_app("clinic", "media").await;
        go(&h);
        h.backups.tick().await;
        assert!(h.faults().is_empty());
    }

    let h = Harness::enrolled().await;
    h.clinic().await;
    h.runner.then_snapshot(failing("no"));
    h.run_app("clinic", "media").await;
    h.link.unenrol().await.unwrap();
    assert!(h.faults().is_empty());
    assert!(h.app_status("clinic", "media").last_run.is_none());
}

// spec: BKP#runs-outliving-their-app-backup
#[tokio::test(start_paused = true)]
async fn a_run_whose_app_is_uninstalled_ends_and_is_reported_but_files_no_fault() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.runner.holding().then_snapshot(failing("no"));
    h.backups
        .run_now("media", Some(&app("clinic")), None)
        .unwrap();
    h.runner.held().await;
    h.phase("clinic", false);
    h.backups.tick().await;
    h.runner.release();
    h.idle().await;
    assert_eq!(h.requests("/backup-report")[0]["outcome"], "failure");
    assert!(h.faults().is_empty());
}

// spec: BKPM#status
#[tokio::test(start_paused = true)]
async fn a_waiting_run_names_the_backup_it_waits_for_even_once_that_is_no_longer_the_hosts() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.runner.holding();
    h.backups
        .run_now("media", Some(&app("clinic")), None)
        .unwrap();
    h.runner.held().await;
    h.backups.run_now("seedling-config", None, None).unwrap();
    assert_eq!(
        h.app_status("clinic", "media").running.unwrap().waiting_for,
        None
    );
    h.phase("clinic", false);
    h.backups.tick().await;
    assert!(h.backups.status().unwrap().apps.is_empty());
    assert_eq!(
        waited_for(h.status(OwnType::Config).running),
        Some("media of clinic".into())
    );

    h.runner.release();
    h.idle().await;
    assert!(h.status(OwnType::Config).last_run.is_some());
}

// spec: BKPM#status
#[tokio::test(start_paused = true)]
async fn a_waiting_run_does_not_wait_for_one_that_has_had_its_turn_however_it_ended() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.phase("lab", true);
    h.declare("lab", &[("media", covering(&["data"], &[]))]);
    h.volume("lab", "data", "slide").await;
    let start_logs = || h.backups.run_now("seedling-logs", None, None).unwrap();
    let start = |name: &str| h.backups.run_now("media", Some(&app(name)), None).unwrap();
    let waits_for = |name: &str| waited_for(h.app_status(name, "media").running);
    h.runner.holding();

    for panics in [false, true] {
        // The logs, which come first of the sources, are held at sending their
        // report, with their turn given back.
        let delivering = h.backups.delivering.lock().await;
        h.runner.inspecting(move |staged| {
            if panics && staged.ends_with("seedling-logs") {
                panic!("the run driver fell over");
            }
        });
        start_logs();
        start("clinic");
        start("lab");
        assert_eq!(waits_for("clinic").as_deref(), Some("seedling-logs"));
        if !panics {
            h.runner.held().await;
            h.runner.release();
        }
        h.runner.held().await;
        let logs = h.status(OwnType::Logs).running.expect("it is reporting");
        assert_eq!((logs.waiting, logs.waiting_for), (false, None));
        assert_eq!(waits_for("lab").as_deref(), Some("media of clinic"));
        drop(delivering);
        h.runner.release();
        h.runner.held().await;
        h.runner.release();
        h.idle().await;
    }

    h.runner.inspecting(|_| ());
    start_logs();
    h.runner.held().await;
    start("clinic");
    h.link.unenrol().await.unwrap();
    h.idle().await;
    h.enrol(OTHER).await;
    start("lab");
    h.runner.held().await;
    start("clinic");
    assert_eq!(waits_for("clinic").as_deref(), Some("media of lab"));
    h.runner.release();
    h.runner.held().await;
    h.runner.release();
    h.idle().await;
}

// spec: BKP#runs-outliving-their-app-backup
#[tokio::test(start_paused = true)]
async fn a_run_that_ends_after_its_app_is_deregistered_leaves_nothing_on_the_next_of_its_name() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.answers.lock().report = 503;
    h.runner.holding().then_snapshot(failing("no"));
    h.backups
        .run_now("media", Some(&app("clinic")), None)
        .unwrap();
    h.runner.held().await;

    h.db.call(|db| declared::delete_app(db, &app("clinic")).unwrap());
    h.declare("clinic", &[("media", covering(&["data"], &[]))]);
    h.runner.release();
    h.idle().await;

    let status = h.app_status("clinic", "media");
    assert_eq!((status.last_run, status.retry_after), (None, None));
    assert!(h.faults().is_empty());
    let kept =
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap());
    assert_eq!(kept.len(), 1, "its report is still to be sent");
    let restarted = h.restarted().status().unwrap().apps.remove(0);
    assert_eq!(restarted.last_run, None);
    let figures = h.backups.figures();
    let media = figures
        .iter()
        .find(|f| f.source == source("clinic", "media"));
    assert_eq!(
        media.unwrap().runs,
        [("success", 0), ("failure", 0), ("skipped", 0)]
    );
}

impl Harness {
    /// A run of `clinic`'s backup has been started and waits for one of the
    /// logs, which is held.
    async fn clinic_waiting() -> Self {
        let h = Self::enrolled().await;
        h.clinic().await;
        h.runner.holding();
        h.backups.run_now("seedling-logs", None, None).unwrap();
        h.runner.held().await;
        h.backups
            .run_now("media", Some(&app("clinic")), None)
            .unwrap();
        h
    }

    fn reports_of(&self, backup_type: &str) -> Vec<Value> {
        let mut reports = self.requests("/backup-report");
        reports.retain(|r| r["type"] == backup_type);
        reports
    }
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn a_run_whose_app_is_deregistered_while_it_waits_fails_at_its_turn() {
    for namesake in [false, true] {
        let h = Harness::clinic_waiting().await;
        h.db.call(|db| {
            declared::delete_app(db, &app("clinic")).unwrap();
            db.conn
                .execute("DELETE FROM registered_apps WHERE name = 'clinic'", [])
                .unwrap();
        });
        if namesake {
            h.phase("clinic", true);
            h.declare("clinic", &[("media", covering(&["data"], &[]))]);
            h.db.call(|db| store::claim(db, &source("clinic", "media")).unwrap());
        }
        h.runner.release();
        h.idle().await;

        assert_eq!(h.runner.started().len(), 1, "nothing is fetched for it");
        let reports = h.reports_of("media");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0]["outcome"], "failure");
        assert_eq!(reports[0]["instance"], "clinic");
        let error = reports[0]["error"].as_str().unwrap();
        assert!(error.contains("clinic was deregistered"), "{error}");
        assert!(h.faults().is_empty());
        if namesake {
            let status = h.app_status("clinic", "media");
            assert_eq!((status.last_run, status.retry_after), (None, None));
            let figures = h.backups.figures();
            let media = figures
                .iter()
                .find(|f| f.source == source("clinic", "media"));
            assert_eq!(media.unwrap().runs[1], ("failure", 0));

            h.backups
                .run_now("media", Some(&app("clinic")), None)
                .unwrap();
            h.runner.held().await;
            h.runner.release();
            h.idle().await;
            let last = h.app_status("clinic", "media").last_run.unwrap();
            assert_eq!(last.outcome, Outcome::Success, "its own runs go on");
        }
    }
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn a_waiting_run_fails_where_it_cannot_be_told_whether_its_app_was_deregistered() {
    let h = Harness::clinic_waiting().await;
    h.db.call(|db| {
        db.conn
            .execute("ALTER TABLE backup_sources RENAME TO away", [])
            .unwrap();
    });
    h.runner.release();
    h.idle().await;
    assert_eq!(h.runner.started().len(), 1, "nothing is fetched for it");
    let reports = h.reports_of("media");
    assert_eq!(reports.len(), 1);
    let error = reports[0]["error"].as_str().unwrap();
    assert!(error.contains("cannot tell whether"), "{error}");
}

// spec: BKP#runs-outliving-their-app-backup
#[tokio::test(start_paused = true)]
async fn a_waiting_run_goes_on_where_its_app_is_only_uninstalled_or_drops_the_backup() {
    for uninstalled in [true, false] {
        let h = Harness::clinic_waiting().await;
        if uninstalled {
            h.phase("clinic", false);
        } else {
            h.declare("clinic", &[]);
        }
        h.backups.tick().await;
        h.runner.release();
        h.runner.held().await;
        h.runner.release();
        h.idle().await;
        assert_eq!(h.runner.started().len(), 2);
        assert_eq!(h.reports_of("media")[0]["outcome"], "success");
    }
}

// spec: BKP#runs-outliving-their-app-backup
#[tokio::test(start_paused = true)]
async fn a_run_covers_the_volumes_declared_when_it_started() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.runner.holding();
    let seen = seen_by(&h.runner);
    h.backups
        .run_now("media", Some(&app("clinic")), None)
        .unwrap();
    h.declare("clinic", &[("media", covering(&["other"], &[]))]);
    h.runner.held().await;
    h.runner.release();
    h.idle().await;
    assert_eq!(seen.lock()[0].0, "volumes/data/photo");
}

// spec: BKP#freezing-app-volumes
// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn the_views_of_a_run_go_however_it_ends_and_before_its_source_is_given_back() {
    for h in [Harness::enrolled().await, Harness::snapshotting().await] {
        let data = h.clinic().await;
        let staged = h.staged("clinic", "media");

        h.runner.then_snapshot(failing("no"));
        h.run_app("clinic", "media").await;
        assert!(!staged.exists(), "after a failure");

        h.runner.inspecting(|_| panic!("the run driver fell over"));
        h.run_app("clinic", "media").await;
        assert!(!staged.exists(), "after a panic");
        h.runner.inspecting(|_| ());

        h.runner.holding();
        h.backups
            .run_now("media", Some(&app("clinic")), None)
            .unwrap();
        h.runner.held().await;
        assert!(staged.join("volumes/data/photo").exists());
        h.link.unenrol().await.unwrap();
        h.idle().await;
        assert!(!staged.exists(), "after a cancellation");
        assert_eq!(std::fs::read_to_string(data.join("photo")).unwrap(), "live");
    }
}

// spec: BKP#freezing-app-volumes
#[tokio::test(start_paused = true)]
async fn views_left_by_a_killed_daemon_are_removed_without_touching_the_volumes() {
    for h in [Harness::enrolled().await, Harness::snapshotting().await] {
        let data = h.clinic().await;
        let (staged, kept) = (h.staged("clinic", "media"), h.staged("lab", "media"));
        let view = staged.join("volumes").join("data");
        std::fs::create_dir_all(view.parent().unwrap()).unwrap();
        if h.volumes.snapshotting() {
            h.volumes.snapshot_view(&data, &view).await.unwrap();
        } else {
            h.volumes.live_view(&data, &view).await.unwrap();
        }
        // As a live view whose mount cannot be taken away would look.
        let stuck = kept.join("external").join("data");
        std::fs::create_dir_all(&stuck).unwrap();
        std::fs::write(stuck.join("photo"), "live").unwrap();

        h.restarted().sweep_staging().await;
        assert!(!staged.exists());
        assert_eq!(std::fs::read_to_string(data.join("photo")).unwrap(), "live");
        assert!(stuck.join("photo").exists(), "nothing in it is deleted");
    }
}

// spec: BKP#freezing-app-volumes
// spec: FLT#reporting-faults
#[tokio::test(start_paused = true)]
async fn a_view_that_cannot_be_taken_away_is_a_fault_and_is_tried_again_until_it_is() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.runner.holding();
    h.backups
        .run_now("media", Some(&app("clinic")), None)
        .unwrap();
    h.runner.held().await;
    let stuck = h.stuck("clinic");
    assert!(h.views_left().is_empty());
    h.runner.release();
    h.idle().await;
    let held = h.views_left();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].0, "clinic/media");
    assert!(held[0].1.contains(&stuck.0.display().to_string()));
    assert_eq!(
        h.app_status("clinic", "media").last_run.unwrap().outcome,
        Outcome::Success
    );

    // No longer one of the host's, and the host not enrolled: it is there
    // all the same.
    h.phase("clinic", false);
    h.link.unenrol().await.unwrap();
    let retry_at = || h.backups.live.lock().left[&source("clinic", "media")].retry_at;
    let mut waits = Vec::new();
    for _ in 0..8 {
        let due = retry_at();
        let wait = due - Instant::now();
        waits.push(wait.as_secs());
        h.advance(wait - Duration::from_secs(1)).await;
        h.backups.tick().await;
        assert_eq!(retry_at(), due, "not before the wait is over");
        h.advance(Duration::from_secs(1)).await;
        h.backups.tick().await;
        assert_ne!(retry_at(), due);
    }
    assert_eq!(waits, [60, 120, 240, 480, 960, 1920, 3600, 3600]);
    assert_eq!(h.views_left(), held, "one fault, however often it is tried");
    assert!(stuck.0.join("photo").exists(), "nothing in it is deleted");

    stuck.let_go();
    h.advance(60 * MINUTE).await;
    h.backups.tick().await;
    assert!(h.views_left().is_empty());
    assert!(h.backups.live.lock().left.is_empty());
    assert!(!h.staged("clinic", "media").exists());
}

// spec: BKP#freezing-app-volumes
#[tokio::test(start_paused = true)]
async fn views_left_are_not_tried_again_during_a_run_of_theirs_nor_does_one_start_during_a_try() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    let stuck = h.stuck("clinic");
    h.backups.sweep_staging().await;
    assert_eq!(h.views_left().len(), 1);

    h.runner.holding();
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.runner.held().await;
    h.backups
        .run_now("media", Some(&app("clinic")), None)
        .unwrap();
    stuck.let_go();
    h.advance(MINUTE).await;
    h.backups.tick().await;
    assert_eq!(h.views_left().len(), 1, "its run is waiting its turn");

    let trying = {
        let live = h.backups.live.lock();
        Arc::clone(&live.left[&source("clinic", "media")].trying)
    };
    let trying = trying.lock_owned().await;
    h.runner.release();
    h.until("the first run did not end", || {
        h.status(OwnType::Logs).running.is_none()
    })
    .await;
    settled().await;
    assert_eq!(h.runner.started().len(), 1, "a try is under way");
    drop(trying);
    h.runner.held().await;
    assert!(h.views_left().is_empty(), "the run took them away first");
    h.runner.release();
    h.idle().await;
    assert!(h.views_left().is_empty());
}

// spec: BKP#freezing-app-volumes
// spec: FLT#reporting-faults
#[tokio::test(start_paused = true)]
async fn a_restart_tries_views_left_again_and_clears_the_faults_of_those_that_are_gone() {
    let h = Harness::enrolled().await;
    let clinic = h.stuck("clinic");
    let lab = h.stuck("lab");
    let subjects = || h.views_left().into_iter().map(|f| f.0).collect::<Vec<_>>();
    h.backups.sweep_staging().await;
    assert_eq!(subjects(), ["clinic/media", "lab/media"]);

    clinic.let_go();
    let restarted = h.restarted();
    restarted.sweep_staging().await;
    assert_eq!(subjects(), ["lab/media"], "and no other's");

    // Something is there and it cannot be told what.
    lab.let_go();
    let folder = lab.0.parent().unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    std::fs::write(folder, "").unwrap();
    h.restarted().sweep_staging().await;
    assert_eq!(subjects(), ["lab/media"]);
    h.advance(MINUTE).await;
    restarted.tick().await;
    assert_eq!(subjects(), ["lab/media"]);

    std::fs::remove_dir_all(&h.paths.staging).unwrap();
    h.restarted().sweep_staging().await;
    assert!(subjects().is_empty(), "with the whole staging folder");
}

// spec: BKPM#status
#[tokio::test(start_paused = true)]
async fn the_status_lists_the_app_backups_by_app_and_then_by_type() {
    let h = Harness::new().await;
    for name in ["lab", "clinic", "absent"] {
        h.phase(name, name != "absent");
        h.declare(
            name,
            &[
                ("tamanu-files", covering(&["data"], &[])),
                ("media", covering(&["data"], &[])),
            ],
        );
    }
    let status = h.backups.status().unwrap();
    let listed: Vec<_> = status
        .apps
        .iter()
        .map(|a| (a.app.as_str(), a.backup_type.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("clinic", "media"),
            ("clinic", "tamanu-files"),
            ("lab", "media"),
            ("lab", "tamanu-files"),
        ]
    );
}

// spec: MTR#seedling-metrics
#[tokio::test(start_paused = true)]
async fn an_app_backups_figures_go_with_it() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    h.run_app("clinic", "media").await;
    let media = |h: &Harness| {
        h.backups
            .figures()
            .into_iter()
            .find(|f| f.source == source("clinic", "media"))
    };
    let figures = media(&h).unwrap();
    assert_eq!(figures.runs[0], ("success", 1));
    assert_eq!(figures.uploaded_bytes, 1234);

    h.phase("clinic", false);
    assert!(media(&h).is_none());
    h.backups.tick().await;
    h.phase("clinic", true);
    assert_eq!(media(&h).unwrap().runs[0], ("success", 0));
}

// spec: BKPM#run-events
// spec: EVT#server-events
#[tokio::test(start_paused = true)]
async fn an_app_backups_events_carry_its_app() {
    let h = Harness::enrolled().await;
    h.clinic().await;
    let mut events = h.events.subscribe();
    h.run_app("clinic", "media").await;
    let events: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok())
        .map(|e| serde_json::to_value(e).unwrap())
        .filter(|e| e["backup_type"] == "media")
        .collect();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e["instance"] == "clinic"));
}
