use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;

use super::*;
use crate::system::stub::StubVolumeStorage;

struct Fixture {
    _tmp: tempfile::TempDir,
    store: VolumeStore,
    stub: Arc<StubVolumeStorage>,
    cipher: Cipher,
    dir: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let stub = Arc::new(StubVolumeStorage::default());
    let store = VolumeStore::new(tmp.path(), stub.clone()).unwrap();
    let dir = tmp.path().join("tmpfs-volumes").join("app-volume-keys");
    Fixture {
        _tmp: tmp,
        store,
        stub,
        cipher: Cipher::for_tests(),
        dir,
    }
}

fn declared(writes: &[(&str, &str)]) -> DeclaredWrites {
    owned_by(VolumeOwner::default(), writes)
}

fn owned_by(owner: VolumeOwner, writes: &[(&str, &str)]) -> DeclaredWrites {
    DeclaredWrites {
        owner,
        files: writes
            .iter()
            .map(|(path, contents)| ((*path).to_owned(), Bytes::from(contents.to_string())))
            .collect(),
    }
}

impl Fixture {
    async fn create(&self, writes: &[(&str, &str)]) {
        assert!(
            ensure_dir(&self.store, &self.cipher, &self.dir, &declared(writes))
                .await
                .unwrap()
        );
    }

    fn writes(&self, writes: &[(&str, &str)]) -> Writes {
        Writes::new(&self.cipher, &declared(writes)).unwrap()
    }

    async fn update(&self, writes: &[(&str, &str)]) -> PassOutcome {
        update(&self.store, &self.cipher, &self.dir, &self.writes(writes))
            .await
            .unwrap()
    }

    async fn create_owned(&self, owner: VolumeOwner, writes: &[(&str, &str)]) {
        assert!(
            ensure_dir(
                &self.store,
                &self.cipher,
                &self.dir,
                &owned_by(owner, writes)
            )
            .await
            .unwrap()
        );
    }

    async fn update_owned(&self, owner: VolumeOwner, writes: &[(&str, &str)]) -> PassOutcome {
        let writes = Writes::new(&self.cipher, &owned_by(owner, writes)).unwrap();
        update(&self.store, &self.cipher, &self.dir, &writes)
            .await
            .unwrap()
    }

    /// The owner the runtime last gave `path`, the volume's root for "".
    fn owner(&self, path: &str) -> Option<VolumeOwner> {
        let path = if path.is_empty() {
            self.dir.clone()
        } else {
            self.dir.join(path)
        };
        self.stub.owner(&path)
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(path)).ok()
    }

    fn put(&self, path: &str, contents: &str) {
        std::fs::write(self.dir.join(path), contents).unwrap();
    }

    async fn standing(&self, writes: &[(&str, &str)]) -> Standing {
        standing(&self.dir, Some(self.writes(writes).set_digest())).await
    }
}

fn withheld(outcome: PassOutcome) -> Vec<String> {
    match outcome {
        PassOutcome::Completed(report) => report.withheld.iter().map(|p| p.to_string()).collect(),
        other => panic!("expected a completed pass, got {other:?}"),
    }
}

// spec: ACTU#applied-write-record
#[tokio::test]
async fn creation_seeds_the_directory_and_commits_a_record_in_line_with_it() {
    let f = fixture();
    f.create(&[("/conf/key.pem", "one")]).await;

    assert_eq!(f.read("conf/key.pem").as_deref(), Some("one"));
    assert_eq!(
        f.standing(&[("/conf/key.pem", "one")]).await,
        Standing::InLine
    );
    assert_eq!(
        f.standing(&[("/conf/key.pem", "two")]).await,
        Standing::NotInLine
    );
    let record = std::fs::read_to_string(record_path(&f.dir)).unwrap();
    assert!(
        !record.contains("one"),
        "the record holds digests, not contents"
    );
}

// spec: ACTU#bringing-a-directory-in-line
#[tokio::test]
async fn a_changed_write_reaches_a_file_the_app_left_alone() {
    let f = fixture();
    f.create(&[("/key.pem", "one")]).await;

    assert!(withheld(f.update(&[("/key.pem", "two")]).await).is_empty());

    assert_eq!(f.read("key.pem").as_deref(), Some("two"));
    assert_eq!(f.standing(&[("/key.pem", "two")]).await, Standing::InLine);
    assert!(matches!(
        f.update(&[("/key.pem", "two")]).await,
        PassOutcome::AlreadyInLine
    ));
}

// spec: ACTU#bringing-a-directory-in-line
#[tokio::test]
async fn a_file_the_app_changed_or_deleted_stays_the_apps() {
    let f = fixture();
    f.create(&[("/edited", "one"), ("/deleted", "one")]).await;
    f.put("edited", "the app's");
    std::fs::remove_file(f.dir.join("deleted")).unwrap();

    let left = withheld(f.update(&[("/edited", "two"), ("/deleted", "two")]).await);

    assert_eq!(left, ["edited", "deleted"]);
    assert_eq!(f.read("edited").as_deref(), Some("the app's"));
    assert_eq!(f.read("deleted"), None);
    // Still the app's at the next change.
    let left = withheld(
        f.update(&[("/edited", "three"), ("/deleted", "three")])
            .await,
    );
    assert_eq!(left, ["edited", "deleted"]);
}

// spec: ACTU#bringing-a-directory-in-line
#[tokio::test]
async fn an_app_edit_is_told_apart_whether_or_not_its_size_matches() {
    let f = fixture();
    f.create(&[("/same", "one"), ("/longer", "one")]).await;
    f.put("same", "eno");
    f.put("longer", &"x".repeat(4096));

    let left = withheld(f.update(&[("/same", "two"), ("/longer", "two")]).await);

    assert_eq!(left, ["same", "longer"]);
    assert_eq!(f.read("same").as_deref(), Some("eno"));
    assert_eq!(f.read("longer").map(|s| s.len()), Some(4096));
}

// spec: ACTU#bringing-a-directory-in-line
#[tokio::test]
async fn a_dropped_path_is_deleted_only_while_it_holds_the_runtimes_write() {
    let f = fixture();
    f.create(&[("/keep", "k"), ("/untouched", "u"), ("/edited", "e")])
        .await;
    f.put("edited", "the app's");

    assert!(withheld(f.update(&[("/keep", "k")]).await).is_empty());

    assert_eq!(f.read("untouched"), None);
    assert_eq!(f.read("edited").as_deref(), Some("the app's"));
    // Forgotten: declaring it again does not take the app's file.
    let left = withheld(f.update(&[("/keep", "k"), ("/edited", "e")]).await);
    assert_eq!(left, ["edited"]);
}

// spec: ACTU#bringing-a-directory-in-line
#[tokio::test]
async fn a_directory_the_runtime_made_goes_once_nothing_needs_it() {
    let f = fixture();
    f.create(&[("/a/b/one", "1"), ("/c/two", "2")]).await;
    f.put("c/app-file", "the app's");

    assert!(withheld(f.update(&[("/three", "3")]).await).is_empty());

    assert!(!f.dir.join("a").exists());
    assert_eq!(f.read("c/app-file").as_deref(), Some("the app's"));
    // Once the app's file goes, the directory it kept goes at the next pass.
    std::fs::remove_file(f.dir.join("c/app-file")).unwrap();
    assert!(withheld(f.update(&[("/four", "4")]).await).is_empty());
    assert!(!f.dir.join("c").exists());
}

// spec: ACTU#bringing-a-directory-in-line
#[cfg(unix)]
#[tokio::test]
async fn anything_other_than_a_regular_file_is_left_as_it_is() {
    let f = fixture();
    f.create(&[("/link", "one"), ("/under/f", "one")]).await;
    std::fs::remove_file(f.dir.join("link")).unwrap();
    std::os::unix::fs::symlink("elsewhere", f.dir.join("link")).unwrap();
    std::fs::remove_dir_all(f.dir.join("under")).unwrap();
    f.put("under", "a file now");

    let left = withheld(f.update(&[("/link", "two"), ("/under/f", "two")]).await);

    assert_eq!(left, ["link", "under/f"]);
    assert!(f.dir.join("link").is_symlink());
    assert_eq!(f.read("under").as_deref(), Some("a file now"));
}

// spec: ACTU#bringing-a-directory-in-line
#[tokio::test]
async fn a_write_not_yet_recorded_is_found_and_recorded_by_the_next_pass() {
    let f = fixture();
    f.create(&[("/key", "one")]).await;
    // As a pass that stopped after writing and before recording leaves it.
    f.put("key", "two");

    assert!(withheld(f.update(&[("/key", "two")]).await).is_empty());
    assert!(withheld(f.update(&[("/key", "three")]).await).is_empty());
    assert_eq!(f.read("key").as_deref(), Some("three"));
}

// spec: ACTU#bringing-a-directory-in-line
#[tokio::test]
async fn a_noted_write_not_yet_recorded_is_the_runtimes_after_another_change() {
    let f = fixture();
    f.create(&[("/key", "one")]).await;
    // As a pass towards "two" leaves it when it stops after writing and
    // before recording.
    let path = record_path(&f.dir);
    let Loaded::Present(mut record) = load(&path).await else {
        panic!("a record");
    };
    record.set = None;
    record.pending.insert(
        "key".into(),
        f.writes(&[("/key", "two")]).entries[0].applied(),
    );
    commit(&path, &record).await.unwrap();
    f.put("key", "two");

    // The writes have moved on again before the next pass.
    assert!(withheld(f.update(&[("/key", "three")]).await).is_empty());
    assert_eq!(f.read("key").as_deref(), Some("three"));
    let Loaded::Present(record) = load(&path).await else {
        panic!("a record");
    };
    assert!(record.pending.is_empty());
}

// spec: ACTU#in-line
#[cfg(unix)]
#[tokio::test]
async fn a_pass_that_stops_part_way_leaves_the_directory_not_in_line() {
    use std::os::unix::fs::PermissionsExt;

    let f = fixture();
    let before = [("/a", "1"), ("/b", "1"), ("/sub/c", "1")];
    f.create(&before).await;
    let sub = f.dir.join("sub");
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(sub.join("probe"), "").is_ok() {
        // Permissions do not hold for this user, so nothing can fail here.
        return;
    }

    // Deletes /b, then fails to write /sub/c.
    let failed = update(
        &f.store,
        &f.cipher,
        &f.dir,
        &f.writes(&[("/a", "1"), ("/sub/c", "2")]),
    )
    .await;
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(failed.is_err());
    assert_eq!(f.read("b"), None);

    assert_eq!(f.standing(&before).await, Standing::NotInLine);
    assert!(withheld(f.update(&before).await).is_empty());
    assert_eq!(f.read("b").as_deref(), Some("1"));
    assert_eq!(f.standing(&before).await, Standing::InLine);
}

// spec: ACTU#bringing-a-directory-in-line
#[tokio::test]
async fn only_the_last_write_to_a_path_counts() {
    let f = fixture();
    f.create(&[("/key", "one"), ("/./key", "two")]).await;
    assert_eq!(f.read("key").as_deref(), Some("two"));
    assert_eq!(
        f.standing(&[("/key", "one"), ("/other/../key", "two")])
            .await,
        Standing::InLine
    );
}

// spec: ACTU#applied-write-record
#[tokio::test]
async fn a_directory_with_no_record_is_adopted_as_it_stands() {
    let f = fixture();
    f.create(&[("/key", "one"), ("/edited", "one")]).await;
    f.put("upload", "the app's");
    f.put("edited", "the app's");
    std::fs::remove_file(record_path(&f.dir)).unwrap();
    let current = [("/key", "one"), ("/edited", "one"), ("/missing", "one")];

    assert_eq!(f.standing(&current).await, Standing::NotInLine);
    assert!(
        !ensure_dir(&f.store, &f.cipher, &f.dir, &declared(&current))
            .await
            .unwrap(),
        "a start leaves it for the pass"
    );
    assert_eq!(withheld(f.update(&current).await), ["edited"]);

    assert_eq!(f.read("upload").as_deref(), Some("the app's"));
    assert_eq!(f.read("edited").as_deref(), Some("the app's"));
    assert_eq!(f.read("missing").as_deref(), Some("one"));
    assert_eq!(f.standing(&current).await, Standing::InLine);

    // What it held as declared is the runtime's from then on.
    let changed = [("/key", "two"), ("/edited", "two"), ("/missing", "two")];
    assert_eq!(withheld(f.update(&changed).await), ["edited"]);
    assert_eq!(f.read("key").as_deref(), Some("two"));
    assert_eq!(f.read("missing").as_deref(), Some("two"));
}

// spec: ACTU#applied-write-record
#[tokio::test]
async fn a_record_that_cannot_be_read_leaves_the_directory_alone() {
    let f = fixture();
    f.create(&[("/key", "one")]).await;
    std::fs::write(record_path(&f.dir), b"not a record").unwrap();

    let err = update(&f.store, &f.cipher, &f.dir, &f.writes(&[("/key", "two")]))
        .await
        .unwrap_err();

    assert!(
        matches!(err, TmpfsWriteError::RecordUnreadable { .. }),
        "{err}"
    );
    assert_eq!(f.read("key").as_deref(), Some("one"));
    assert!(matches!(
        f.standing(&[("/key", "two")]).await,
        Standing::Unknown(_)
    ));
    // Creation finds it present and leaves it too.
    assert!(
        !ensure_dir(&f.store, &f.cipher, &f.dir, &declared(&[("/key", "two")]))
            .await
            .unwrap()
    );
    assert_eq!(f.read("key").as_deref(), Some("one"));
}

// spec: ACTU#volume-creation-and-seeding
#[tokio::test]
async fn a_creation_whose_writes_conflict_leaves_no_directory() {
    let f = fixture();
    for (writes, conflicting, why) in [
        (
            [("/a", "file"), ("/a/b", "beneath it")],
            "a/b",
            "it lies beneath another declared write",
        ),
        (
            [("/a/b", "beneath it"), ("/a", "file")],
            "a",
            "other declared writes lie beneath it",
        ),
    ] {
        let err = ensure_dir(&f.store, &f.cipher, &f.dir, &declared(&writes))
            .await
            .unwrap_err();

        let TmpfsWriteError::Conflict { path, why: said } = &err else {
            panic!("expected a conflict, got {err}");
        };
        assert_eq!((path.as_str(), *said), (conflicting, why));
        assert!(!f.dir.exists());
        assert!(!record_path(&f.dir).exists());
    }
}

// spec: ACTU#applied-write-record
#[tokio::test]
async fn a_new_directory_carries_nothing_over_from_an_earlier_record() {
    let f = fixture();
    f.create(&[("/key", "one")]).await;
    std::fs::remove_dir_all(&f.dir).unwrap();

    f.create(&[("/other", "two")]).await;

    let record = std::fs::read_to_string(record_path(&f.dir)).unwrap();
    let record: Record = serde_json::from_str(&record).unwrap();
    assert_eq!(record.files.keys().collect::<Vec<_>>(), ["other"]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_record_is_readable_by_the_daemon_alone() {
    use std::os::unix::fs::PermissionsExt;

    let f = fixture();
    f.create(&[("/key", "one")]).await;
    assert!(withheld(f.update(&[("/key", "two")]).await).is_empty());

    let mode = std::fs::metadata(record_path(&f.dir))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

// spec: ACTU#applied-write-record
#[tokio::test]
async fn a_record_commit_leaves_what_sits_beside_it() {
    let f = fixture();
    f.create(&[("/key", "one")]).await;
    let record = record_path(&f.dir);
    let records = record.parent().unwrap();
    let beside = records.join(".app-volume-keys.new");
    std::fs::write(&beside, "someone else's").unwrap();

    assert!(withheld(f.update(&[("/key", "two")]).await).is_empty());

    assert_eq!(std::fs::read_to_string(&beside).unwrap(), "someone else's");
    assert_eq!(std::fs::read_dir(records).unwrap().count(), 2);
    assert_eq!(f.standing(&[("/key", "two")]).await, Standing::InLine);
}

#[tokio::test]
async fn standing_reports_a_missing_directory_as_absent() {
    let f = fixture();
    assert_eq!(f.standing(&[]).await, Standing::Absent);
    assert!(matches!(
        f.update(&[("/key", "one")]).await,
        PassOutcome::Absent
    ));
}

// spec: ACTU#failed-passes
#[test]
fn failed_passes_back_off_until_one_completes() {
    let volumes = TmpfsVolumes::new(Arc::new(Cipher::for_tests()), PathBuf::from("/nowhere"));
    let now = Instant::now();

    assert!(volumes.due("v", "a", now));
    assert_eq!(volumes.failed("v", "a", now), Duration::from_secs(30));
    assert!(!volumes.due("v", "a", now));
    assert!(volumes.due("v", "a", now + Duration::from_secs(30)));
    assert!(
        volumes.due("v", "b", now),
        "a change makes the next pass due"
    );

    assert_eq!(
        volumes.failed("v", "b", now),
        Duration::from_secs(60),
        "a change of writes does not end the failures"
    );
    assert!(!volumes.due("v", "b", now));
    // Absent from one iteration's targets, it keeps its back-off.
    volumes.set_targets(HashMap::new());
    assert!(!volumes.due("v", "b", now));
    for _ in 0..10 {
        volumes.failed("v", "a", now);
    }
    assert_eq!(volumes.failed("v", "a", now), Duration::from_secs(600));

    volumes.completed("v");
    assert!(volumes.due("v", "a", now));
    assert_eq!(volumes.failed("v", "a", now), Duration::from_secs(30));
}

#[test]
fn unchanged_writes_are_digested_once() {
    let volumes = TmpfsVolumes::new(Arc::new(Cipher::for_tests()), PathBuf::from("/nowhere"));
    let one = declared(&[("/key", "one")]);

    let first = volumes.writes("v", &one).unwrap();
    assert!(Arc::ptr_eq(&first, &volumes.writes("v", &one).unwrap()));
    assert!(Arc::ptr_eq(
        &first,
        &volumes.writes("v", &declared(&[("/key", "one")])).unwrap()
    ));

    let two = volumes.writes("v", &declared(&[("/key", "two")])).unwrap();
    assert_ne!(first.set_digest(), two.set_digest());
}

// spec: SEC#withheld-values
#[test]
fn an_error_naming_a_declared_path_masks_or_leaves_out_its_sensitive_values() {
    let err = TmpfsWriteError::Conflict {
        path: "keys/hunter2.pem".into(),
        why: "it lies beneath another declared write",
    };
    let mut sensitive = crate::runtime::redact::SensitiveValues::default();
    sensitive.insert("hunter2");

    let masked = err.describe(Some(&sensitive));
    assert!(!masked.contains("hunter2"), "{masked}");
    assert!(masked.contains("keys/"), "{masked}");
    let unknown = err.describe(None);
    assert!(!unknown.contains("hunter2"), "{unknown}");
    assert!(unknown.contains("it lies beneath"), "{unknown}");
}

#[test]
fn record_paths_sit_beside_the_volumes_root() {
    assert_eq!(
        record_path(Path::new("/run/seedling/tmpfs-volumes/app-volume-keys")),
        Path::new("/run/seedling/tmpfs-records/app-volume-keys")
    );
}

#[test]
fn confined_paths_resolve_by_their_text() {
    let path = |p: &str| ConfinedPath::normalise(p).map(|p| p.to_string());
    assert_eq!(path("/a/./b/../c").as_deref(), Some("a/c"));
    assert_eq!(path("/"), None);
    assert_eq!(path("a/../.."), None);
}

/// The definition of an app writing `key` into a tmpfs volume from a
/// parameter, beside a non-tmpfs volume with a declared write of its own.
fn definition_with_key(key: &str) -> Arc<crate::defs::app::AppDef> {
    let (engine, mut scope, app) =
        crate::setup_language(&crate::ScriptLimits::default(), Default::default())
            .expect("the scope builds");
    *app.stored.lock() = [("key".to_owned(), key.to_owned())].into();
    crate::tests::run_script(
        &engine,
        &mut scope,
        r#"
        let key = app.param("key");
        app.volume("keys").tmpfs().write("/server.key", key.value());
        app.volume("data").write("/seed", "kept");
        "#,
    )
    .expect("the script evaluates");
    app.def.load_full()
}

// spec: ACTU#tmpfs-declared-write-changes
// spec: GRUN#initiating-runs
#[tokio::test]
async fn a_parameter_change_holds_gate_runs_until_its_volume_is_in_line() {
    let f = fixture();
    let app = seedling_protocol::names::AppName::new("app").unwrap();
    let before = definition_with_key("one");
    let after = definition_with_key("two");
    let volumes_state = TmpfsVolumes::new(
        Arc::new(Cipher::for_tests()),
        f.dir.parent().unwrap().to_path_buf(),
    );

    let volumes = named_tmpfs_volumes(&app, &before);
    assert_eq!(
        volumes
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["app-volume-keys"],
        "only the tmpfs volume is kept in line"
    );
    assert!(
        all_in_line(&volumes_state, &app, &after).await.unwrap(),
        "a volume with no directory holds nothing back"
    );

    let (_, declared) = &volumes[0];
    assert!(
        ensure_dir(&f.store, &f.cipher, &f.dir, declared)
            .await
            .unwrap()
    );
    assert!(all_in_line(&volumes_state, &app, &before).await.unwrap());
    assert!(!all_in_line(&volumes_state, &app, &after).await.unwrap());

    let (_, changed) = &named_tmpfs_volumes(&app, &after)[0];
    let writes = Writes::new(&f.cipher, changed).unwrap();
    update(&f.store, &f.cipher, &f.dir, &writes).await.unwrap();

    assert!(all_in_line(&volumes_state, &app, &after).await.unwrap());
    assert_eq!(f.read("server.key").as_deref(), Some("two"));
}

const ONE: VolumeOwner = VolumeOwner {
    uid: 10001,
    gid: 10001,
};

const TWO: VolumeOwner = VolumeOwner {
    uid: 10002,
    gid: 20,
};

// spec: ACTU#volume-ownership
#[tokio::test]
async fn creation_gives_the_root_files_and_directories_the_owner() {
    let f = fixture();
    f.create_owned(ONE, &[("/sub/key", "one")]).await;

    assert_eq!(f.owner(""), Some(ONE));
    assert_eq!(f.owner("sub"), Some(ONE));
    assert_eq!(f.owner("sub/key"), Some(ONE));
}

// spec: ACTU#volume-ownership
#[tokio::test]
async fn a_change_of_owner_alone_brings_the_directory_in_line_with_it() {
    let f = fixture();
    let writes = [("/sub/key", "one"), ("/edited", "one")];
    f.create_owned(ONE, &writes).await;
    f.put("edited", "the app's");

    let changed = Writes::new(&f.cipher, &owned_by(TWO, &writes)).unwrap();
    assert_eq!(
        standing(&f.dir, Some(changed.set_digest())).await,
        Standing::NotInLine,
        "a change of owner is a change to the declared writes"
    );
    assert_eq!(withheld(f.update_owned(TWO, &writes).await), ["edited"]);

    assert_eq!(f.owner(""), Some(TWO));
    assert_eq!(f.owner("sub"), Some(TWO));
    assert_eq!(f.owner("sub/key"), Some(TWO));
    assert_eq!(f.read("sub/key").as_deref(), Some("one"));
    assert_eq!(
        f.owner("edited"),
        Some(ONE),
        "a file the app changed keeps the owner it has"
    );
    assert_eq!(
        standing(&f.dir, Some(changed.set_digest())).await,
        Standing::InLine
    );
}

// spec: ACTU#volume-ownership
// spec: ACTU#applied-write-record
#[tokio::test]
async fn adopting_a_directory_gives_its_declared_files_the_owner() {
    let f = fixture();
    f.create_owned(ONE, &[("/key", "one")]).await;
    std::fs::remove_file(record_path(&f.dir)).unwrap();

    f.update_owned(TWO, &[("/key", "one")]).await;

    assert_eq!(f.owner(""), Some(TWO));
    assert_eq!(f.owner("key"), Some(TWO));
}
