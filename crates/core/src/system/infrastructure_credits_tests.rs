//! Holds what `seedling-licences` says of the software the runtime runs to the
//! images the runtime pins.

use seedling_licences::INFRASTRUCTURE;

use super::{caddy::CADDY_IMAGE, resolver::RESOLVER_IMAGE, translator::TRANSLATOR_IMAGE};

fn credited(name: &str) -> &'static str {
    INFRASTRUCTURE
        .iter()
        .find(|i| i.name == name)
        .and_then(|i| i.version)
        .unwrap_or_else(|| panic!("{name} is credited with no version"))
}

// spec: LIC#infrastructure-software-credits
#[test]
fn the_versions_credited_are_those_of_the_pinned_images() {
    // The tag is the Caddy version and a build serial.
    let (_, tag) = CADDY_IMAGE.rsplit_once(':').unwrap();
    let (caddy, _serial) = tag.rsplit_once('-').unwrap();
    assert_eq!(credited("Caddy"), caddy);

    let (_, coredns) = RESOLVER_IMAGE.rsplit_once(':').unwrap();
    assert_eq!(credited("CoreDNS"), coredns);

    // A digest says nothing of the version, so the two are written here as a
    // pair: moving the image means giving the version it moves to.
    assert_eq!(
        (TRANSLATOR_IMAGE, credited("Tayga")),
        (
            "ghcr.io/apalrd/tayga@sha256:57d60923429d5ca6f488b8d6caba110cf43470bf68fade5ae442ffce2a12232d",
            "0.9.6"
        )
    );
}

// spec: LIC#infrastructure-software-credits
#[test]
fn every_third_party_plugin_built_into_the_proxy_is_credited() {
    let plugins: Vec<(&str, &str)> = include_str!("../../../../docker/caddy/Containerfile")
        .lines()
        .filter_map(|l| l.trim().strip_prefix("--with "))
        .filter_map(|l| l.trim_end_matches('\\').trim().split_once('@'))
        .collect();
    assert!(!plugins.is_empty());
    for (module, version) in plugins {
        let (_, name) = module.rsplit_once('/').unwrap();
        let credited = credited(name);
        let version = version.strip_prefix('v').unwrap_or(version);
        // A commit is credited by its short form.
        let is_commit = version.len() == 40;
        assert!(
            version == credited || (is_commit && version.starts_with(credited)),
            "{name} is built at {version} and credited at {credited}"
        );
    }
}
