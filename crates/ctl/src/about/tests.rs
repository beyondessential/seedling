use seedling_licences::Package;

use super::*;

fn sample() -> Listing {
    let package = |name: &str, version: &str| Package {
        name: name.to_owned(),
        version: version.to_owned(),
        licence: "MIT".to_owned(),
        address: format!("https://example.com/{name}"),
        texts: vec![0],
    };
    Listing {
        packages: vec![
            package("ape", "1.0.0"),
            package("ape", "2.10.0"),
            package("zebra", "3.0.0"),
        ],
        texts: vec!["Do as you like.".to_owned()],
    }
}

fn printed(command: Option<&AboutCommand>, listing: Option<&Listing>) -> io::Result<String> {
    let mut out = Vec::new();
    run(command, || listing, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

// spec: CLI#about
#[test]
fn about_prints_the_version_addresses_and_notice() {
    let out = printed(None, None).unwrap();
    for part in [env!("CARGO_PKG_VERSION"), SOURCE, PUBLISHER, NOTICE] {
        assert!(out.contains(part), "{part} in {out}");
    }
}

// spec: CLI#about
#[test]
fn infrastructure_software_is_printed_one_to_a_line_without_a_listing() {
    let out = printed(Some(&AboutCommand::Infrastructure), None).unwrap();
    let rows: Vec<Vec<&str>> = out
        .lines()
        .map(|l| l.split_whitespace().collect())
        .collect();
    assert_eq!(rows.len(), INFRASTRUCTURE.len());
    assert!(rows.contains(&vec![
        "PostgreSQL",
        "varies",
        "PostgreSQL",
        "https://github.com/postgres/postgres"
    ]));
}

// spec: CLI#about
#[test]
fn packages_are_printed_one_to_a_line() {
    assert_eq!(
        printed(Some(&AboutCommand::Packages), Some(&sample())).unwrap(),
        "ape    1.0.0   MIT\nape    2.10.0  MIT\nzebra  3.0.0   MIT\n"
    );
}

// spec: CLI#about
#[test]
fn a_package_is_printed_whole_at_each_version() {
    let name = "ape".to_owned();
    assert_eq!(
        printed(Some(&AboutCommand::Package { name }), Some(&sample())).unwrap(),
        "ape 1.0.0\nMIT\nhttps://example.com/ape\n\nDo as you like.\n\n\
         ape 2.10.0\nMIT\nhttps://example.com/ape\n\nDo as you like.\n"
    );
}

// spec: CLI#about
#[test]
fn a_package_that_is_not_there_is_an_error_naming_it() {
    let name = "ap".to_owned();
    let e = printed(Some(&AboutCommand::Package { name }), Some(&sample())).unwrap_err();
    assert!(e.to_string().ends_with("named ap"), "{e}");
}

// spec: LIC#package-contents
#[test]
fn a_build_without_a_listing_says_so_rather_than_printing_none() {
    let name = "ape".to_owned();
    for command in [AboutCommand::Packages, AboutCommand::Package { name }] {
        let e = printed(Some(&command), None).unwrap_err();
        assert_eq!(e.to_string(), NO_LISTING);
    }
}
