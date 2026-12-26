use super::*;

fn status() -> InfraStatus {
    let seedling = |state: &str, instances| {
        json!({ "state": state, "software": "Seedling", "version": "0.26.0",
                "image": null, "instances": instances })
    };
    serde_json::from_value(json!({
        "proxy": {
            "state": "upgrading", "software": "Caddy", "version": "2.11.9",
            "image": "example.com/caddy:2.11.9-2",
            "instances": [
                { "name": "seedling-caddy-blue", "serving": true, "version": null,
                  "image": "example.com/caddy:edge", "started_at": "2026-12-01T00:00:00.5Z" },
                { "name": "seedling-caddy-green", "serving": false, "version": "2.11.9",
                  "image": "example.com/caddy:2.11.9-2", "started_at": null },
            ],
        },
        "resolver": {
            "state": null, "software": "CoreDNS", "version": "1.12.1",
            "image": "example.com/coredns:1.12.1", "instances": null,
        },
        "nat64": {
            "state": "inactive", "software": "Tayga", "version": "0.9.6",
            "image": "example.com/tayga", "instances": [],
        },
        "daemon": seedling("running", json!([
            { "name": null, "serving": true, "version": "0.26.0",
              "image": null, "started_at": "2026-12-01T00:00:00Z" },
        ])),
        "web": seedling("disconnected", json!([])),
        "mesh": {
            "state": "running", "software": "Seedling", "version": null, "image": null,
            "instances": [
                { "name": null, "serving": true, "version": "0.25.0",
                  "image": null, "started_at": "2026-12-01T00:00:00Z",
                  "replaced_libraries": ["libc.so.6", "libgcc_s.so.1"] },
            ],
        },
    }))
    .unwrap()
}

// spec: CLI#infrastructure-status
#[test]
fn each_component_is_shown_with_its_instances() {
    let mut out = Vec::new();
    render(&status(), &mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "\
proxy     upgrading     Caddy 2.11.9  example.com/caddy:2.11.9-2
    seedling-caddy-blue  version undetermined  serving  started 2026-12-01T00:00:00Z  image example.com/caddy:edge
    seedling-caddy-green  version 2.11.9  not serving  started undetermined  image example.com/caddy:2.11.9-2
resolver  undetermined  CoreDNS 1.12.1  example.com/coredns:1.12.1
    instances undetermined
nat64     inactive      Tayga 0.9.6  example.com/tayga
daemon    running       Seedling 0.26.0
    instance  version 0.26.0  serving  started 2026-12-01T00:00:00Z
web       disconnected  Seedling 0.26.0
mesh      running       Seedling undetermined
    instance  version 0.25.0  serving  started 2026-12-01T00:00:00Z
        libraries updated since it started: libc.so.6, libgcc_s.so.1
"
    );
}

// spec: CLI#infrastructure-status
#[test]
fn libraries_that_cannot_be_told_are_not_shown_as_up_to_date() {
    let shown = |libraries| {
        let mut status = status();
        status.mesh.instances.as_mut().unwrap()[0].replaced_libraries = libraries;
        let mut out = Vec::new();
        render(&status, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    assert!(shown(None).contains("updated since it started: undetermined"));
    assert!(!shown(Some(vec![])).contains("libraries"));
}

// spec: CLI#infrastructure-status
#[test]
fn what_the_server_says_cannot_drive_the_terminal() {
    let mut status = status();
    status.web.software = "Seed\u{1b}[2Jling".to_owned();
    status.web.version = Some("0.26.0\nproxy     running".to_owned());
    status.web.instances = Some(vec![Instance {
        name: Some("one\u{7}two".to_owned()),
        serving: Some(true),
        version: None,
        image: Some("example.com/web\u{1b}]0;x\u{7}".to_owned()),
        started_at: None,
        replaced_libraries: None,
    }]);
    status.web.image = Some("example.com/web\u{1b}[31m".to_owned());
    let mut out = Vec::new();
    render(&status, &mut out).unwrap();
    let shown = String::from_utf8(out).unwrap();
    assert!(
        shown.contains(
            "\
web       disconnected  Seed\\u{1b}[2Jling 0.26.0\\nproxy     running  example.com/web\\u{1b}[31m
    one\\u{7}two  version undetermined  serving  started undetermined  image example.com/web\\u{1b}]0;x\\u{7}
"
        ),
        "{shown}"
    );
}
