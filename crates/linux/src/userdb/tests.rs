use super::*;

fn db(dir: &tempfile::TempDir) -> HostUserDatabase {
    HostUserDatabase {
        dir: dir.path().join("userdb"),
        subuid: dir.path().join("subuid"),
        subgid: dir.path().join("subgid"),
        nsswitch: dir.path().join("nsswitch.conf"),
    }
}

// spec: LINUX#container-id-ranges
#[test]
fn parses_subordinate_id_files() {
    let ranges = parse_subordinate_ids(
        "# comment\nubuntu:100000:65536\n\nbroken line\nother:200000:not-a-number\n1001:300000:1000\n",
    );
    assert_eq!(ranges, vec![(100_000, 65_536), (300_000, 1_000)]);
}

// spec: LINUX#container-id-ranges
#[test]
fn publishes_records_as_nss_systemd_reads_them() {
    let dir = tempfile::tempdir().unwrap();
    let users = db(&dir);
    users.publish("seedling-web-8", 524_288).unwrap();
    let root = dir.path().join("userdb");

    let user: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("seedling-web-8.user")).unwrap())
            .unwrap();
    assert_eq!(user["userName"], "seedling-web-8");
    assert_eq!(user["uid"], 524_288);
    assert_eq!(user["gid"], 524_288);
    assert_eq!(user["disposition"], "container");
    let group: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("seedling-web-8.group")).unwrap())
            .unwrap();
    assert_eq!(group["groupName"], "seedling-web-8");
    assert_eq!(group["gid"], 524_288);

    assert_eq!(
        fs::read_link(root.join("524288.user")).unwrap(),
        Path::new("seedling-web-8.user")
    );
    assert_eq!(
        fs::read_link(root.join("524288.group")).unwrap(),
        Path::new("seedling-web-8.group")
    );
    assert!(
        root.join("seedling-web-8:seedling-web-8.membership")
            .exists()
    );
    for file in ["seedling-web-8.user", "seedling-web-8.group"] {
        let mode = fs::metadata(root.join(file)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644, "{file}");
    }

    users.publish("seedling-web-8", 524_288).unwrap();
}

// spec: LINUX#container-id-ranges
#[test]
fn unpublish_removes_every_file_and_tolerates_absence() {
    let dir = tempfile::tempdir().unwrap();
    let users = db(&dir);
    users.publish("seedling-proxy-9", 589_824).unwrap();
    users.unpublish("seedling-proxy-9", 589_824).unwrap();
    let left: Vec<_> = fs::read_dir(dir.path().join("userdb")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
    users.unpublish("seedling-proxy-9", 589_824).unwrap();
}

// spec: LINUX#container-id-ranges
#[test]
fn unpublish_leaves_links_another_publisher_put_under_the_first_id() {
    let dir = tempfile::tempdir().unwrap();
    let users = db(&dir);
    users.publish("seedling-proxy-9", 589_824).unwrap();
    let root = dir.path().join("userdb");
    fs::remove_file(root.join("589824.user")).unwrap();
    symlink("vm-guest.user", root.join("589824.user")).unwrap();
    fs::remove_file(root.join("589824.group")).unwrap();
    fs::write(root.join("589824.group"), "{}\n").unwrap();

    users.unpublish("seedling-proxy-9", 589_824).unwrap();
    let mut left: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, ["589824.group", "589824.user"]);
}

// spec: LINUX#container-id-ranges
#[test]
fn taken_includes_subordinate_ranges_and_existing_users() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("subuid"), "ubuntu:600000:65536\n").unwrap();
    let users = db(&dir);
    let taken = users.taken().unwrap();
    assert!(taken.overlaps(600_000, 1));
    assert!(taken.overlaps(0, 1), "root is always enumerated");
}

// spec: LINUX#user-namespace-facilities
#[test]
fn nsswitch_must_consult_systemd_for_users_and_groups() {
    assert!(nsswitch_consults_systemd(
        "passwd:         files systemd\ngroup:          files [SUCCESS=merge] systemd\n"
    ));
    assert!(!nsswitch_consults_systemd("passwd: files\ngroup: files\n"));
    assert!(!nsswitch_consults_systemd(
        "passwd: files systemd\ngroup: files\n"
    ));
    assert!(!nsswitch_consults_systemd(
        "# passwd: files systemd\npasswd: files\ngroup: files systemd\n"
    ));
    assert!(!nsswitch_consults_systemd(
        "passwd: files # systemd\ngroup: files systemd\n"
    ));
}

// spec: LINUX#user-namespace-facilities
#[test]
fn an_unreadable_nsswitch_is_undetermined() {
    let dir = tempfile::tempdir().unwrap();
    assert!(db(&dir).consults_published_records().is_err());
    fs::write(
        dir.path().join("nsswitch.conf"),
        "passwd: files systemd\ngroup: files systemd\n",
    )
    .unwrap();
    assert_eq!(db(&dir).consults_published_records(), Ok(true));
}
