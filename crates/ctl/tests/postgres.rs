//! `postgres` commands run as the built binary, for what they accept before
//! any connection is made.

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

// spec: CLI#postgres
#[test]
fn held_offers_list_and_drop() {
    let out = ctl(&["postgres", "held", "--help"]);
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.contains("list") && help.contains("drop"), "{help}");
}

// spec: CLI#postgres
#[test]
fn a_held_database_is_named_by_its_identifier() {
    for args in [
        &["postgres", "held", "drop", "orders", "--yes"][..],
        &[
            "postgres",
            "databases",
            "map",
            "shop",
            "orders",
            "main",
            "--held-database-id",
            "orders",
        ][..],
    ] {
        let out = ctl(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}
