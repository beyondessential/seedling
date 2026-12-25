use super::*;

fn dir(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, contents) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    dir
}

// spec: LIC#package-contents
#[test]
fn every_licence_and_notice_text_is_carried() {
    let dir = dir(&[
        ("LICENSE-APACHE", "apache"),
        ("license-mit", "mit"),
        ("NOTICE.txt", "notice"),
        ("COPYING", "copying"),
        ("LICENSES/ISC.txt", "isc"),
        ("README.md", "readme"),
        ("licence.rs", "code"),
        ("Copyright.mjs", "code"),
        ("LICENSE-EMPTY", "\n"),
    ]);
    let (licence, texts) = of(Some("MIT"), dir.path()).unwrap();
    assert_eq!(licence, "MIT");
    let (carried, standard) = texts.split_at(texts.len() - 1);
    let mut carried = carried.to_vec();
    carried.sort();
    assert_eq!(carried, ["apache", "copying", "isc", "mit", "notice"]);
    assert!(standard[0].contains("Permission is hereby granted"));
}

#[test]
fn an_older_way_of_writing_an_expression_is_read() {
    let dir = dir(&[("LICENSE", "text")]);
    for (declared, licence) in [
        ("MIT/Apache-2.0", "MIT OR Apache-2.0"),
        ("Apache-2.0 / MIT", "Apache-2.0 OR MIT"),
        ("MPL-2.0+", "MPL-2.0+"),
        (
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            "(MIT OR Apache-2.0) AND Unicode-3.0",
        ),
    ] {
        assert_eq!(of(Some(declared), dir.path()).unwrap().0, licence);
    }
}

// spec: LIC#package-contents
#[test]
fn a_package_without_texts_has_the_standard_ones() {
    let dir = dir(&[]);
    let (_, texts) = of(Some("MIT OR Apache-2.0"), dir.path()).unwrap();
    assert_eq!(texts.len(), 2);
    assert!(texts[0].contains("Permission is hereby granted"));
    assert!(texts[1].contains("Apache License"));

    let (_, texts) = of(Some("GPL-3.0-or-later"), dir.path()).unwrap();
    assert!(texts[0].contains("GNU GENERAL PUBLIC LICENSE"));

    let (_, texts) = of(Some("Apache-2.0 WITH LLVM-exception"), dir.path()).unwrap();
    assert_eq!(texts.len(), 2);
    assert!(texts[1].contains("LLVM"));
}

// spec: LIC#package-contents
#[test]
fn a_notice_alone_is_joined_by_the_standard_texts() {
    let dir = dir(&[("NOTICE.md", "derived from elsewhere")]);
    let (_, texts) = of(Some("MIT"), dir.path()).unwrap();
    assert_eq!(texts.len(), 2);
    assert_eq!(texts[0], "derived from elsewhere");
    assert!(texts[1].contains("Permission is hereby granted"));
}

// A package shipping the text of one licence it offers ships nothing for the
// others, whose terms the release passes on just the same.
// spec: LIC#package-contents
#[test]
fn a_licence_the_package_carries_no_text_for_has_its_standard_one() {
    let dir = dir(&[("LICENSE-MIT", "mit as this package words it")]);
    let (_, texts) = of(Some("MIT OR Apache-2.0"), dir.path()).unwrap();
    assert_eq!(texts.len(), 3);
    assert_eq!(texts[0], "mit as this package words it");
    assert!(texts[1].contains("Permission is hereby granted"));
    assert!(texts[2].contains("Apache License"));
}

// spec: LIC#package-contents
#[test]
fn a_licence_of_its_own_is_carried_by_the_package_alone() {
    let dir = dir(&[("LICENSE", "ours alone")]);
    let (licence, texts) = of(Some("LicenseRef-ours"), dir.path()).unwrap();
    assert_eq!(licence, "LicenseRef-ours");
    assert_eq!(texts, ["ours alone"]);
}

// spec: LIC#package-contents
#[test]
fn a_licence_that_is_not_known_is_refused() {
    let dir = dir(&[]);
    assert!(of(None, dir.path()).is_err());
    assert!(of(Some("Whatever-1.0"), dir.path()).is_err());
    assert!(of(Some("LicenseRef-ours"), dir.path()).is_err());
}

#[test]
fn a_directory_that_cannot_be_read_is_not_one_without_texts() {
    let e = of(Some("MIT"), Path::new("/nonexistent")).unwrap_err();
    assert!(e.contains("/nonexistent"), "{e}");
}
