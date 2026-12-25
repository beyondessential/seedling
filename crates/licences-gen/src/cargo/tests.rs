use serde_json::json;

use super::*;

fn package(name: &str, source: Option<&str>) -> serde_json::Value {
    json!({
        "id": name, "name": name, "version": "1.0.0", "license": "MIT",
        "repository": null, "source": source, "manifest_path": format!("/crates/{name}/Cargo.toml"),
    })
}

fn dep(name: &str, kinds: &[Option<&str>]) -> serde_json::Value {
    let kinds: Vec<_> = kinds.iter().map(|k| json!({ "kind": k })).collect();
    json!({ "pkg": name, "dep_kinds": kinds })
}

fn sample() -> Metadata {
    let registry = Some("registry+https://github.com/rust-lang/crates.io-index");
    serde_json::from_value(json!({
        "packages": [
            package("prog", None),
            package("ours", None),
            package("other-prog", None),
            package("linked", registry),
            package("tested", registry),
            package("built", registry),
            package("both", registry),
            package("elsewhere", registry),
        ],
        "resolve": { "nodes": [
            { "id": "prog", "deps": [
                dep("ours", &[None]), dep("tested", &[Some("dev")]), dep("built", &[Some("build")]),
            ] },
            { "id": "ours", "deps": [dep("linked", &[None]), dep("both", &[Some("dev"), None])] },
            { "id": "other-prog", "deps": [dep("elsewhere", &[None])] },
            { "id": "linked", "deps": [dep("both", &[None])] },
            { "id": "tested", "deps": [] },
            { "id": "built", "deps": [] },
            { "id": "both", "deps": [] },
            { "id": "elsewhere", "deps": [] },
        ] },
    }))
    .unwrap()
}

// spec: LIC#package-contents
#[test]
fn what_is_compiled_in_is_reached_through_our_own_crates() {
    let mut names: Vec<_> = compiled_into(&["prog"], sample())
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    names.sort();
    assert_eq!(names, ["both", "linked"]);
}

#[test]
fn a_program_the_workspace_does_not_have_is_an_error() {
    let e = compiled_into(&["gone"], sample()).err().unwrap();
    assert!(e.contains("gone"), "{e}");
}

#[test]
fn an_address_is_one_a_browser_can_follow() {
    let with = |repository: Option<&str>| {
        let mut package: Package = serde_json::from_value(package("x", Some("r"))).unwrap();
        package.repository = repository.map(str::to_owned);
        address(&package)
    };
    assert_eq!(
        with(Some("https://github.com/a/x.git")),
        "https://github.com/a/x"
    );
    let registry = "https://crates.io/crates/x/1.0.0";
    assert_eq!(with(None), registry);
    assert_eq!(with(Some("git@github.com:a/x")), registry);
    assert_eq!(with(Some("javascript:alert(1)")), registry);
}

// spec: LIC#package-contents
#[test]
fn what_a_release_builds_is_read_from_its_matrix() {
    let workflow = "
jobs:
  build:
    strategy:
      matrix:
        include:
          # A comment.
          - target: linux
            os: ubuntu
            bins: one two
          - target: windows
            bins: two
          - target: mac
            os: macos
            bins: one two
";
    assert_eq!(
        released(workflow).unwrap(),
        [
            (
                vec!["one".to_owned(), "two".to_owned()],
                vec!["linux".to_owned(), "mac".to_owned()]
            ),
            (vec!["two".to_owned()], vec!["windows".to_owned()]),
        ]
    );
}

#[test]
fn a_workflow_without_a_matrix_or_programs_is_an_error() {
    assert!(
        released("jobs:\n  build:\n")
            .unwrap_err()
            .contains("where the build matrix belongs")
    );
    let no_programs = "
jobs:
  build:
    strategy:
      matrix:
        include:
          - target: linux
            os: ubuntu
";
    assert!(
        released(no_programs)
            .unwrap_err()
            .contains("builds linux with no programs")
    );
}

// The listing is of a release, so it covers every target the release builds.
// spec: LIC#package-contents
#[test]
fn the_release_workflow_is_read_as_it_stands() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let matrix = fs::read_to_string(root.join(RELEASE_WORKFLOW)).unwrap();
    let released = released(&matrix).unwrap();
    let targets: Vec<&str> = released
        .iter()
        .flat_map(|(_, targets)| targets.iter().map(String::as_str))
        .collect();
    assert!(
        targets.contains(&"x86_64-unknown-linux-gnu"),
        "{released:?}"
    );
    assert!(targets.contains(&"x86_64-pc-windows-msvc"), "{released:?}");
    for (programs, _) in &released {
        assert!(
            programs.contains(&"seedling-ctl".to_owned()),
            "{released:?}"
        );
    }
}
