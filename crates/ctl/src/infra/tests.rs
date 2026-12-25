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
"
    );
}
