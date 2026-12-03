use super::*;

// spec: BKP#log-contents
#[test]
fn the_live_file_and_its_rotations_belong_and_nothing_else_does() {
    let live = OsStr::new("audit.log");
    for name in [
        "audit.log",
        "audit.log.1",
        "audit.log.2.gz",
        "audit.log-20261203",
        "audit.log-20261203.gz",
    ] {
        assert!(belongs(live, OsStr::new(name)), "{name}");
    }
    for name in [
        "audit.logger",
        "audit.log.",
        "audit.log-",
        "audit",
        "old-audit.log",
        "other.log",
    ] {
        assert!(!belongs(live, OsStr::new(name)), "{name}");
    }
}

// spec: BKP#log-contents
#[test]
fn staging_takes_the_audit_logs_files_alone_with_their_contents_and_times() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let dest = dir.path().join("dest");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(logs.join("audit.log"), "live\n").unwrap();
    std::fs::write(logs.join("audit.log.1.gz"), "rotated\n").unwrap();
    std::fs::write(logs.join("unrelated.log"), "other\n").unwrap();
    std::fs::create_dir(logs.join("audit.log.d")).unwrap();
    let modified = std::fs::metadata(logs.join("audit.log.1.gz"))
        .unwrap()
        .modified()
        .unwrap();

    stage(&logs.join("audit.log"), &dest).unwrap();

    let mut names: Vec<_> = std::fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["audit.log", "audit.log.1.gz"]);
    assert_eq!(
        std::fs::read_to_string(dest.join("audit.log.1.gz")).unwrap(),
        "rotated\n"
    );
    assert_eq!(
        std::fs::metadata(dest.join("audit.log.1.gz"))
            .unwrap()
            .modified()
            .unwrap(),
        modified
    );
}

// spec: BKP#log-contents
#[test]
fn a_copy_keeps_the_originals_contents_and_modification_time() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("audit.log.1");
    let to = dir.path().join("copy");
    std::fs::write(&from, "rotated\n").unwrap();
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    File::options()
        .write(true)
        .open(&from)
        .unwrap()
        .set_modified(past)
        .unwrap();

    copy(&from, &to).unwrap();

    assert_eq!(std::fs::read_to_string(&to).unwrap(), "rotated\n");
    assert_eq!(std::fs::metadata(&to).unwrap().modified().unwrap(), past);
}

// spec: BKP#log-contents
#[test]
fn a_directory_that_is_missing_or_a_file_cannot_be_staged_from() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("dest");
    std::fs::create_dir(&dest).unwrap();

    let missing = dir.path().join("gone");
    let err = stage(&missing.join("audit.log"), &dest).unwrap_err();
    assert!(err.contains("gone"), "{err}");

    let file = dir.path().join("file");
    std::fs::write(&file, "x").unwrap();
    let err = stage(&file.join("audit.log"), &dest).unwrap_err();
    assert!(err.contains("file"), "{err}");
}

// spec: BKP#log-contents
#[test]
fn an_absent_live_file_stages_whatever_rotations_there_are() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("dest");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dir.path().join("audit.log.1"), "rotated\n").unwrap();

    stage(&dir.path().join("audit.log"), &dest).unwrap();

    assert!(dest.join("audit.log.1").exists());
    assert!(!dest.join("audit.log").exists());
}
