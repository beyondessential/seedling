use super::*;

fn package(name: &str, texts: &[usize]) -> Package {
    Package {
        name: name.to_owned(),
        version: "1.2.3".to_owned(),
        licence: "MIT OR Apache-2.0".to_owned(),
        address: format!("https://example.com/{name}"),
        texts: texts.to_vec(),
    }
}

fn sample() -> Listing {
    Listing {
        packages: vec![package("ape", &[0, 1]), package("bee", &[1])],
        texts: vec!["MIT text\n".to_owned(), "Apache text\n".to_owned()],
    }
}

fn written(write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> String {
    let mut out = Vec::new();
    write(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

// spec: LIC#seedlings-licence
#[test]
fn the_notice_names_the_holder_the_licence_and_the_absence_of_warranty() {
    assert!(NOTICE.contains("Beyond Essential Systems"));
    assert!(NOTICE.contains("either version 3 of the License, or (at your option) any later"));
    assert!(NOTICE.contains("WITHOUT ANY WARRANTY"));
}

// spec: LIC#seedlings-licence
#[test]
fn the_licence_is_the_whole_of_the_gpl() {
    assert!(LICENCE.contains("GNU GENERAL PUBLIC LICENSE"));
    assert!(LICENCE.contains("END OF TERMS AND CONDITIONS"));
}

// spec: LIC#package-contents
#[test]
fn an_entry_is_written_with_all_of_its_texts() {
    let listing = sample();
    assert_eq!(
        written(|out| listing.write_entry(&listing.packages[0], out)),
        "ape 1.2.3\nMIT OR Apache-2.0\nhttps://example.com/ape\n\nMIT text\n\nApache text\n"
    );
}

// spec: LIC#package-contents
#[test]
fn the_whole_listing_is_written_with_each_text_once() {
    let all = written(|out| write_all(Some(&sample()), out));
    assert!(all.starts_with(NOTICE));
    assert!(all.contains(SOURCE));
    assert!(
        all.contains("\nPostgreSQL varies\nPostgreSQL\nhttps://github.com/postgres/postgres\n")
    );
    assert!(
        all.contains(
            "ape 1.2.3\nMIT OR Apache-2.0\nhttps://example.com/ape\nLicence texts: 1, 2\n"
        )
    );
    assert!(
        all.contains("bee 1.2.3\nMIT OR Apache-2.0\nhttps://example.com/bee\nLicence texts: 2\n")
    );
    assert_eq!(all.matches("Apache text").count(), 1);
    assert!(all.contains("---- Licence text 2 ----\n\nApache text"));
}

// spec: LIC#package-contents
#[test]
fn a_build_without_a_listing_says_so() {
    let all = written(|out| write_all(None, out));
    assert!(all.starts_with(NOTICE));
    assert!(all.contains(NO_LISTING));
    assert!(!all.contains("third-party packages"));
    assert!(all.contains("\nTayga "));
}

// spec: LIC#package-contents
#[test]
fn an_embedded_listing_is_whole() {
    let Some(listing) = listing() else { return };
    assert!(!listing.packages.is_empty());
    for package in &listing.packages {
        assert!(!package.licence.is_empty(), "{package:?}");
        assert!(!package.texts.is_empty(), "{package:?}");
        assert!(
            package.texts.iter().all(|t| *t < listing.texts.len()),
            "{package:?}"
        );
    }
}

// spec: LIC#infrastructure-software-credits
#[test]
fn infrastructure_software_is_in_name_order() {
    assert!(INFRASTRUCTURE.is_sorted_by_key(|i| i.name.to_lowercase()));
}
