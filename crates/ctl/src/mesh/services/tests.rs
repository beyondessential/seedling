use clap::Parser;

use super::*;
use crate::output::written;

#[derive(Parser)]
struct TestCli {
    #[command(subcommand)]
    command: ServicesCommand,
}

fn parse(args: &str) -> Option<ServicesCommand> {
    TestCli::try_parse_from(["t"].into_iter().chain(args.split_whitespace()))
        .ok()
        .map(|cli| cli.command)
}

fn node(id: &str, node_type: Option<NodeType>) -> NodeSummary {
    NodeSummary {
        node_id: id.into(),
        mesh_name: format!("{id}.mesh.internal"),
        description: Some(format!("The {id}")),
        node_type,
        dormant: false,
    }
}

fn service(access: Access, nodes: Vec<NodeSummary>) -> ExposedService {
    ExposedService {
        name: "sync".into(),
        port: 8080,
        protocol: Protocol::Tcp,
        tags: vec!["tamanu".into()],
        target: target_of("tamanu/web").unwrap(),
        target_port: 80,
        access,
        nodes,
        compression: Some(true),
        target_missing: false,
    }
}

fn changed(args: &str, now: &ExposedService) -> Result<ChangeServiceParams, String> {
    match parse(&format!("change sync {args}")) {
        Some(ServicesCommand::Change(args)) => change(args, now),
        _ => panic!("{args} does not parse"),
    }
}

// spec: CLI#mesh
#[test]
fn a_service_is_exposed_with_what_is_given() {
    let Some(ServicesCommand::Expose(args)) = parse(
        "expose sync 8080/tcp _site/central --target-port 80 --tag a --tag b --allow n \
         --no-compression",
    ) else {
        panic!("it parses");
    };
    let params = serde_json::to_value(expose(args)).unwrap();
    let expected = json!({
        "name": "sync", "port": 8080, "protocol": "tcp",
        "target": {"kind": "site", "name": "central"}, "target_port": 80,
        "tags": ["a", "b"], "access": "nodes", "nodes": ["n"], "compression": false,
    });
    assert_eq!(params, expected);
    let Some(ServicesCommand::Expose(args)) = parse("expose dns 53/udp app/dns --allow-hosts")
    else {
        panic!("it parses");
    };
    let dns = expose(args);
    assert_eq!((dns.access, dns.compression), (Access::Hosts, None));
    for wrong in [
        "expose sync 8080 _site/central",
        "expose sync 8080/http _site/central",
        "expose sync 8080/tcp central",
        "expose sync 8080/tcp _site/central --allow-all --allow-hosts",
        "expose sync 8080/tcp _site/central --allow-all --allow n",
        "change sync --allow-all --allow-none",
        "change sync --allow-hosts --disallow n",
        "change sync --tag a --no-tags",
        "change sync --compression yes",
    ] {
        assert!(parse(wrong).is_none(), "{wrong}");
    }
}

// spec: CLI#mesh
#[test]
fn nodes_are_added_to_and_taken_from_those_that_a_service_lists() {
    let host = Some(NodeType::HostSigner);
    let now = service(Access::Nodes, vec![node("a", host), node("b", None)]);
    let nodes = |args| changed(args, &now).map(|change| (change.access, change.nodes));
    let of = |nodes: &[&str]| {
        let nodes = nodes.iter().map(|node| (*node).to_owned()).collect();
        Ok((Some(Access::Nodes), Some(nodes)))
    };
    assert_eq!(nodes("--allow c"), of(&["a", "b", "c"]));
    assert_eq!(nodes("--disallow a.mesh.internal"), of(&["b"]));
    assert_eq!(nodes("--allow-none --allow c"), of(&["c"]));
    assert_eq!(nodes("--allow-none"), of(&[]));
    assert_eq!(nodes("--allow-all"), Ok((Some(Access::All), None)));
    assert_eq!(nodes("--tag x"), Ok((None, None)));
    assert!(nodes("--disallow c").is_err());

    let open = service(Access::Hosts, Vec::new());
    assert!(changed("--allow c", &open).is_err());
    let narrowed = changed("--allow-none --allow c", &open).unwrap();
    assert_eq!(narrowed.nodes.unwrap(), ["c"]);

    assert_eq!(changed("--no-tags", &now).unwrap().tags, Some(Vec::new()));
    assert_eq!(
        changed("--compression off", &now).unwrap().compression,
        Some(false)
    );
}

// spec: CLI#mesh
#[test]
fn only_what_takes_a_service_away_waits_for_an_operator() {
    let host = Some(NodeType::HostMember);
    let device = node("phone", None);
    let of_hosts = service(Access::Nodes, vec![node("a", host)]);
    let of_both = service(Access::Nodes, vec![node("a", host), device]);
    let hosts = service(Access::Hosts, Vec::new());
    let all = service(Access::All, Vec::new());
    let taken = |args, now| taken_from(now, &changed(args, now).unwrap());
    for (args, now) in [
        ("--allow b", &of_hosts),
        ("--allow-none --allow a", &of_hosts),
        ("--allow-none --allow a.mesh.internal", &of_hosts),
        ("--allow-hosts", &of_hosts),
        ("--allow-all", &hosts),
        ("--allow-hosts", &hosts),
        ("--target _site/other", &all),
    ] {
        assert_eq!(taken(args, now), None, "{args}");
    }
    assert!(taken("--disallow a", &of_both).unwrap().contains("The a"));
    assert!(taken("--allow-hosts", &of_both).unwrap().contains("phone"));
    for (args, now) in [
        ("--allow-hosts", &all),
        ("--allow-none --allow a", &all),
        ("--allow-none", &hosts),
    ] {
        assert!(taken(args, now).is_some(), "{args}");
    }
}

// spec: MSHM#listing-exposed-services
// spec: MSHM#services-a-peer-offers
#[test]
fn services_are_shown_with_who_can_use_them() {
    let missing = ExposedService {
        target_missing: true,
        ..service(Access::Nodes, Vec::new())
    };
    let shown = written(|out| list(&[service(Access::Hosts, Vec::new()), missing], out));
    assert!(
        shown.contains("sync  8080/tcp  to tamanu/web port 80\n"),
        "{shown}"
    );
    assert!(shown.contains("used by every server"), "{shown}");
    assert!(shown.contains("port 80, which is missing"), "{shown}");
    assert!(shown.contains("no node can use it yet"), "{shown}");
    let theirs = OfferedService {
        name: "sync".into(),
        port: 8080,
        protocol: Protocol::Tcp,
        tags: vec!["a\u{1b}[31m".into()],
    };
    let result = OfferedResult {
        services: vec![theirs],
        unlisted: 0,
    };
    let shown = written(|out| offered(&result, out));
    assert!(shown.starts_with("In the node's own words"), "{shown}");
    assert!(!shown.contains('\u{1b}'), "{shown}");
}

// spec: CLI#mesh
#[test]
fn a_search_sends_what_is_given() {
    for (args, expected) in [
        ("find", json!({"devices": false})),
        (
            "find --name sync --tag a --tag b --protocol udp --devices",
            json!({"name": "sync", "tags": ["a", "b"], "protocol": "udp", "devices": true}),
        ),
    ] {
        let Some(ServicesCommand::Find(args)) = parse(args) else {
            panic!("{args} does not parse");
        };
        assert_eq!(serde_json::to_value(find(args)).unwrap(), expected);
    }
    assert!(parse("find --protocol sctp").is_none());
}

// spec: CLI#mesh
// spec: MSHM#finding-services
#[test]
fn whoever_could_not_be_asked_is_shown_whatever_was_found() {
    let sync = FoundService {
        node: node("central", None),
        service: OfferedService {
            name: "sync".into(),
            port: 8080,
            protocol: Protocol::Tcp,
            tags: vec!["a\u{1b}[31m".into()],
        },
    };
    let mut old = node("old", None);
    old.dormant = true;
    old.description = Some("Old\u{1b}[31m".into());
    let shown = |services: &[&FoundService], not_asked: &[&NodeSummary], devices| {
        let result = FindResult {
            services: services.iter().copied().cloned().collect(),
            not_asked: not_asked.iter().copied().cloned().collect(),
            not_asked_unlisted: if not_asked.is_empty() { 0 } else { 12 },
            devices,
        };
        written(|out| found(&result, out))
    };

    let some = shown(&[&sync], &[&old], false);
    assert!(some.starts_with("In each node's own words"), "{some}");
    assert!(
        some.contains("sync  8080/tcp  at The central (central.mesh.internal)\n"),
        "{some}"
    );
    assert!(some.contains("could not be asked"), "{some}");
    // spec: MSHM#long-lists
    assert!(some.contains("30 days\n    and 12 more\n"), "{some}");
    assert!(
        some.contains("(old.mesh.internal), not heard from in 30 days"),
        "{some}"
    );
    assert!(some.contains("--devices"), "{some}");
    assert!(!some.contains('\u{1b}'), "{some}");

    let nobody_silent = shown(&[], &[], true);
    assert_eq!(
        nobody_silent,
        "No node that was asked offers such a service.\n"
    );
    let some_silent = shown(&[], &[&old], true);
    assert!(
        some_silent.starts_with("None of the nodes that answered"),
        "{some_silent}"
    );
    assert!(some_silent.contains("old.mesh.internal"), "{some_silent}");
}
