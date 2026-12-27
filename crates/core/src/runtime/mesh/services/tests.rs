use seedling_protocol::error::ErrorCode;

use super::*;
use crate::runtime::site_services::{Deletion, EndpointChange, SiteServiceEndpoint};

const NODE: &str = "7f0000000000000000000000000000000000000000000000000000000000000a";

fn site(name: &str) -> SiteServiceName {
    SiteServiceName::new(name).unwrap()
}

fn endpoint(protocol: SiteServiceProtocol, service_port: u16) -> SiteServiceEndpoint {
    SiteServiceEndpoint {
        service_port,
        protocol,
        remote_host: "192.0.2.4".into(),
        remote_port: 9000,
        node_id: None,
    }
}

fn link(protocol: SiteServiceProtocol, remote_port: u16) -> SiteServiceEndpoint {
    SiteServiceEndpoint {
        remote_host: "lusab-babad-babab-babab.mesh.internal".into(),
        remote_port,
        node_id: Some(NODE.into()),
        ..endpoint(protocol, 80)
    }
}

/// A database with one site service, `files`, at TCP port 80 and UDP port 53.
fn db() -> Db {
    let db = Db::open_in_memory().unwrap();
    let files = SiteServiceDef {
        name: site("files"),
        description: None,
        endpoints: vec![
            endpoint(SiteServiceProtocol::Http, 80),
            endpoint(SiteServiceProtocol::Udp, 53),
        ],
        created_at: "t".into(),
    };
    assert!(site_services::create_if_absent(&db, &files).unwrap());
    db
}

fn exposed(name: &str, port: u16) -> ServiceExposed {
    ServiceExposed {
        name: name.into(),
        port,
        protocol: Protocol::Tcp,
        tags: vec!["files".into()],
        target: ServiceRef::Site {
            name: site("files"),
        },
        target_port: 80,
        access: Access::Nodes,
        nodes: vec![NODE.into()],
        compression: Some(true),
    }
}

fn why(refused: Result<(), OiError>) -> String {
    let refused = refused.unwrap_err();
    assert_eq!(refused.code, ErrorCode::RequirementsInvalid);
    refused.message
}

// spec: MSVC#exposed-services
#[test]
fn a_service_is_read_back_as_it_was_kept() {
    let db = db();
    let site = exposed("files", 8080);
    let app = ServiceExposed {
        protocol: Protocol::Udp,
        target: ServiceRef::App {
            app: AppName::new("shop").unwrap(),
            service: AppServiceName::new("web").unwrap(),
        },
        access: Access::Hosts,
        nodes: Vec::new(),
        compression: None,
        ..exposed("app", 8080)
    };
    for service in [&site, &app] {
        put(&db, service).unwrap();
    }
    assert_eq!(list(&db).unwrap(), [app, site.clone()]);
    assert_eq!(get(&db, "files").unwrap(), Some(site));
    assert!(delete(&db, "files").unwrap());
    assert!(!delete(&db, "files").unwrap());
}

// spec: MSHM#exposing-a-service
#[test]
fn a_service_shares_neither_its_name_nor_its_port_and_needs_its_target() {
    let db = db();
    let refused = |service: &ServiceExposed| why(put_checked(&db, service, None).unwrap());
    put_checked(&db, &exposed("files", 8080), None)
        .unwrap()
        .unwrap();
    assert!(refused(&exposed("files", 8081)).contains("already exposes"));
    assert!(refused(&exposed("others", 8080)).contains("files is already at port 8080"));
    // A port belongs to one protocol.
    let over_udp = ServiceExposed {
        protocol: Protocol::Udp,
        target_port: 53,
        compression: None,
        ..exposed("lookups", 8080)
    };
    put_checked(&db, &over_udp, None).unwrap().unwrap();

    let wrong_protocol = ServiceExposed {
        target_port: 53,
        ..exposed("others", 8081)
    };
    assert!(refused(&wrong_protocol).contains("no tcp endpoint at port 53"));
    let nowhere = ServiceExposed {
        target: ServiceRef::Site {
            name: site("nowhere"),
        },
        ..exposed("others", 8081)
    };
    assert!(refused(&nowhere).contains("there is no site service nowhere"));
    assert_eq!(list(&db).unwrap().len(), 2);
}

// spec: MSHM#changing-an-exposed-service
#[test]
fn a_service_that_keeps_a_target_it_has_lost_can_still_be_changed() {
    let db = db();
    let before = exposed("files", 8080);
    put(&db, &before).unwrap();
    let endpoint = endpoint(SiteServiceProtocol::Http, 80);
    let removed = site_services::remove_endpoint_checked(&db, &site("files"), &endpoint);
    assert!(matches!(removed.unwrap(), EndpointChange::Done));
    let open = ServiceExposed {
        access: Access::All,
        nodes: Vec::new(),
        ..before.clone()
    };
    put_checked(&db, &open, Some(&before)).unwrap().unwrap();
    let moved = ServiceExposed {
        target_port: 81,
        ..open.clone()
    };
    why(put_checked(&db, &moved, Some(&open)).unwrap());
}

// spec: MSVC#exposed-services
// spec: SVCM#site-service-deletion
#[test]
fn a_site_service_is_exposed_or_linked_and_never_both() {
    let db = db();
    let files = site("files");
    put(&db, &exposed("shared", 8080)).unwrap();
    let added =
        site_services::add_endpoint_checked(&db, &files, &link(SiteServiceProtocol::Tcp, 1));
    assert!(matches!(added.unwrap(), EndpointChange::Exposed(by) if by == "shared"));
    let deleted = site_services::delete_unmapped(&db, &files);
    assert!(matches!(deleted.unwrap(), Deletion::Exposed(by) if by == "shared"));

    delete(&db, "shared").unwrap();
    let added =
        site_services::add_endpoint_checked(&db, &files, &link(SiteServiceProtocol::Tcp, 1));
    assert!(matches!(added.unwrap(), EndpointChange::Done));
    let refused = why(put_checked(&db, &exposed("shared", 8080), None).unwrap());
    assert!(refused.contains("another node's service"), "{refused}");
}

// spec: MSVC#links
#[test]
fn the_links_are_those_of_every_site_service_each_once() {
    let of = |endpoints: Vec<SiteServiceEndpoint>| SiteServiceDef {
        name: site("one"),
        description: None,
        endpoints,
        created_at: "t".into(),
    };
    let sites = [
        of(vec![
            endpoint(SiteServiceProtocol::Tcp, 80),
            link(SiteServiceProtocol::Tcp, 8080),
        ]),
        of(vec![
            link(SiteServiceProtocol::Tcp, 8080),
            link(SiteServiceProtocol::Udp, 8080),
        ]),
    ];
    let told = |protocol| ToldLink {
        node: NODE.into(),
        port: 8080,
        protocol,
    };
    assert_eq!(
        links(&sites),
        [told(Protocol::Tcp), told(Protocol::Udp)].into()
    );
}

// spec: MSHM#exposing-a-service
#[test]
fn what_no_host_can_expose_is_refused() {
    check(&exposed("files", 8080)).unwrap();
    let refused = |change: &dyn Fn(&mut ServiceExposed), what: &str| {
        let mut service = exposed("files", 8080);
        change(&mut service);
        let why = why(check(&service));
        assert!(why.contains(what), "{why}");
    };
    refused(&|s| s.name = "1files".into(), "name");
    refused(&|s| s.port = 0, "port must be");
    refused(&|s| s.target_port = 0, "target_port");
    refused(&|s| s.tags = vec!["a tag".into()], "tags");
    refused(
        &|s| s.tags = (0..17).map(|n| format!("tag{n}")).collect(),
        "at most 16",
    );
    refused(&|s| s.access = Access::All, "nodes");
    refused(&|s| s.protocol = Protocol::Udp, "compression");
}
