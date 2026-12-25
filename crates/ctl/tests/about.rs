//! `about` commands run as the built binary, for what they need of the
//! machine they run on: neither a server nor a client key.

use std::process::Command;

// spec: CLI#about
#[test]
fn about_needs_no_server_and_makes_no_client_key() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("key");
    for (args, prints) in [
        (&["about"][..], "Beyond Essential Systems"),
        (&["about", "licence"], "GNU GENERAL PUBLIC LICENSE"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_seedling-ctl"))
            .args(["--endpoint", "nowhere.invalid:1", "--key-file"])
            .arg(&key)
            .args(args)
            .output()
            .expect("seedling-ctl runs");
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains(prints), "{stdout}");
        assert!(!key.exists());
    }
}

// spec: CLI#about
#[test]
fn an_unknown_package_exits_with_a_failure() {
    let out = Command::new(env!("CARGO_BIN_EXE_seedling-ctl"))
        .args(["about", "package", "no-such-package"])
        .output()
        .expect("seedling-ctl runs");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
}
