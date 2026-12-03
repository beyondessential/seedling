use super::*;

// spec: BKP#log-contents
#[test]
fn the_directory_is_the_one_the_audit_log_is_in() {
    assert_eq!(
        directory(Path::new("/var/log/seedling/audit.log")),
        Path::new("/var/log/seedling")
    );
    let relative = directory(Path::new("audit.log"));
    assert!(relative.is_absolute(), "{}", relative.display());
}

// spec: BKP#log-contents
#[test]
fn a_directory_that_is_missing_or_a_file_cannot_be_snapshotted() {
    let dir = tempfile::tempdir().unwrap();
    assert!(check(dir.path()).is_ok());

    let missing = dir.path().join("gone");
    assert!(check(&missing).unwrap_err().contains("gone"));

    let file = dir.path().join("file");
    std::fs::write(&file, "x").unwrap();
    assert!(check(&file).unwrap_err().contains("not a directory"));
}
