//! `backups` commands run as the built binary, for what they accept before any
//! connection is made.

use std::process::Command;

fn ctl(args: &[&str]) -> std::process::Output {
    let dir = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_seedling-ctl"))
        .arg("--key-file")
        .arg(dir.path().join("key"))
        .args(args)
        .output()
        .expect("seedling-ctl runs")
}

// spec: CLI#backups
#[test]
fn backups_offers_status_and_run() {
    let out = ctl(&["backups", "--help"]);
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.contains("status"), "{help}");
    assert!(help.contains("run"), "{help}");
}

// spec: CLI#backups
#[test]
fn run_needs_the_type_it_is_to_run() {
    let out = ctl(&["backups", "run"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("<TYPE>"), "{stderr}");
}

// spec: CLI#backups
#[test]
fn run_takes_the_app_whose_backup_it_is_to_run() {
    let out = ctl(&["backups", "run", "--help"]);
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.contains("--app <APP>"), "{help}");

    let out = ctl(&["backups", "run", "media", "--app", "not an app"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--app"), "{stderr}");
}
