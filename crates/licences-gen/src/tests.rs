use super::*;

fn found(name: &str, version: &str, licence: Option<&str>, dir: &Path) -> Found {
    Found {
        name: name.to_owned(),
        version: version.to_owned(),
        licence: licence.map(str::to_owned),
        address: format!("https://example.com/{name}"),
        dir: dir.to_owned(),
    }
}

// spec: LIC#package-contents
#[test]
fn packages_are_listed_in_name_order_with_each_version() {
    let dir = tempfile::tempdir().unwrap();
    let listing = list(vec![
        found("zebra", "1.0.0", Some("MIT"), dir.path()),
        found("@mui/material", "9.0.0", Some("MIT"), dir.path()),
        found("ape", "2.0.0", Some("MIT"), dir.path()),
        found("ape", "1.0.0", Some("MIT"), dir.path()),
        found("ape", "1.10.0", Some("MIT"), dir.path()),
        found("ape", "1.9.0", Some("MIT"), dir.path()),
    ])
    .unwrap();
    let names: Vec<_> = listing
        .packages
        .iter()
        .map(|p| format!("{} {}", p.name, p.version))
        .collect();
    assert_eq!(
        names,
        [
            "ape 1.0.0",
            "ape 1.9.0",
            "ape 1.10.0",
            "ape 2.0.0",
            "@mui/material 9.0.0",
            "zebra 1.0.0"
        ]
    );
}

#[test]
fn a_text_two_packages_carry_is_held_once() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::write(one.path().join("LICENSE"), "Do as\nyou like.\n").unwrap();
    fs::write(two.path().join("LICENSE"), "  Do as you\n  like.\n").unwrap();
    fs::write(two.path().join("NOTICE"), "By two.").unwrap();
    let listing = list(vec![
        found("one", "1.0.0", Some("MIT"), one.path()),
        found("two", "1.0.0", Some("MIT"), two.path()),
    ])
    .unwrap();
    // The standard MIT text both of them name, held once as their own is.
    assert_eq!(listing.texts.len(), 3);
    assert_eq!(listing.texts[0], "Do as\nyou like.\n");
    assert!(listing.texts[1].contains("Permission is hereby granted"));
    assert_eq!(listing.texts[2], "By two.");
    assert_eq!(listing.packages[0].texts, [0, 1]);
    assert_eq!(listing.packages[1].texts, [0, 2, 1]);
}

// spec: LIC#package-contents
#[test]
fn every_package_with_no_known_licence_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let e = list(vec![
        found("ape", "1.0.0", None, dir.path()),
        found("bee", "1.0.0", Some("MIT"), dir.path()),
        found("cat", "1.0.0", Some("SEE LICENSE IN x"), dir.path()),
    ])
    .unwrap_err();
    assert!(e.contains("ape 1.0.0: declares no licence"), "{e}");
    assert!(
        e.contains("cat 1.0.0: declares a licence that cannot be read"),
        "{e}"
    );
    assert!(!e.contains("bee"), "{e}");
}
