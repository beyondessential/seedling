use super::*;

// spec: BKP#audit-log-files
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

// spec: BKP#audit-log-files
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

    stage_audit(&logs.join("audit.log"), &dest).unwrap();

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

// spec: BKP#audit-log-files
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

    copy(&from, &to, false).unwrap();

    assert_eq!(std::fs::read_to_string(&to).unwrap(), "rotated\n");
    assert_eq!(std::fs::metadata(&to).unwrap().modified().unwrap(), past);
}

// spec: BKP#audit-log-files
#[test]
fn a_directory_that_is_missing_or_a_file_cannot_be_staged_from() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("dest");
    std::fs::create_dir(&dest).unwrap();

    let missing = dir.path().join("gone");
    let err = stage_audit(&missing.join("audit.log"), &dest).unwrap_err();
    assert!(err.contains("gone"), "{err}");

    let file = dir.path().join("file");
    std::fs::write(&file, "x").unwrap();
    let err = stage_audit(&file.join("audit.log"), &dest).unwrap_err();
    assert!(err.contains("file"), "{err}");
}

// spec: BKP#audit-log-files
#[test]
fn an_absent_live_file_stages_whatever_rotations_there_are() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("dest");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dir.path().join("audit.log.1"), "rotated\n").unwrap();

    stage_audit(&dir.path().join("audit.log"), &dest).unwrap();

    assert!(dest.join("audit.log.1").exists());
    assert!(!dest.join("audit.log").exists());
}

// spec: BKP#audit-log-files
#[test]
fn the_live_file_is_copied_up_to_its_last_complete_entry_and_rotated_files_linked() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let dest = dir.path().join("dest");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let live = logs.join("audit.log");
    std::fs::write(&live, "{\"a\":1}\n{\"b\":").unwrap();
    std::fs::write(logs.join("audit.log.1"), "{\"z\":0}\n").unwrap();

    stage_audit(&live, &dest).unwrap();
    std::fs::write(&live, "{\"a\":1}\n{\"b\":2}\n{\"c\":3}\n").unwrap();

    assert_eq!(
        std::fs::read_to_string(dest.join("audit.log")).unwrap(),
        "{\"a\":1}\n",
        "fixed at the copy, without the entry still being written"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            std::fs::metadata(dest.join("audit.log.1")).unwrap().ino(),
            std::fs::metadata(logs.join("audit.log.1")).unwrap().ino(),
            "a rotated file is linked"
        );
    }
}

#[test]
fn the_complete_length_ends_after_the_last_line_ending() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f");
    let long = "x".repeat(20_000);
    for (body, len) in [
        (String::new(), 0),
        ("partial".to_owned(), 0),
        ("one\n".to_owned(), 4),
        ("one\ntw".to_owned(), 4),
        (format!("one\n{long}"), 4),
        (format!("{long}\n"), 20_001),
    ] {
        std::fs::write(&path, &body).unwrap();
        let file = File::open(&path).unwrap();
        assert_eq!(complete_len(&file).unwrap(), len, "{body:.10}");
    }
}
