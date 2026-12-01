//! `canopy` commands run as the built binary, for what they do before any
//! connection is made.

use std::{io::ErrorKind, net::UdpSocket, process::Command, time::Duration};

// spec: CLI#canopy
#[test]
fn unenrol_without_yes_sends_nothing_and_says_what_unenrolling_does() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_seedling-ctl"))
        .arg("--endpoint")
        .arg(server.local_addr().unwrap().to_string())
        .arg("--key-file")
        .arg(dir.path().join("key"))
        .args(["canopy", "unenrol"])
        .output()
        .expect("seedling-ctl runs");

    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("faults each app relying on Canopy"),
        "{stderr}"
    );
    assert!(stderr.contains("--yes"), "{stderr}");

    server
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let mut buf = [0; 1500];
    let received = server.recv(&mut buf);
    assert!(
        matches!(&received, Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)),
        "a datagram reached the server: {received:?}"
    );
}
