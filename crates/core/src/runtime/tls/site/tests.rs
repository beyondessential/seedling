use super::*;
use crate::runtime::{
    site_ingress_attachments::AttachmentProtocol,
    site_ingresses,
    tls::test_support::{attach_redirect, site_ingress, tailnet_ingress},
};

fn db() -> Db {
    Db::open_in_memory().unwrap()
}

fn only(db: &Db) -> SiteTls {
    let mut sites = list(db).unwrap();
    assert_eq!(sites.len(), 1);
    sites.remove(0)
}

// spec: TLS#managed-hostname
#[test]
fn a_site_ingress_declares_its_hostname_while_it_serves_tls_on_it() {
    let db = db();
    let name = site_ingress(&db, "portal", "portal.example.com", TlsProvider::Internal);
    assert!(!only(&db).declares(), "nothing is attached");

    attach_redirect(&db, &name, AttachmentProtocol::Tcp);
    let site = only(&db);
    assert!(site.attached && !site.declares(), "tcp is passed through");

    attach_redirect(&db, &name, AttachmentProtocol::Http);
    assert_eq!(only(&db).pins(), Some(Strategy::Internal));

    site_ingresses::set_stale(&db, &name, true).unwrap();
    assert!(!only(&db).declares(), "a stale one serves nothing");
    site_ingresses::set_stale(&db, &name, false).unwrap();
    site_ingresses::update_tls_provider(&db, &name, TlsProvider::None).unwrap();
    assert!(!only(&db).declares(), "it is served in plaintext");
}

// spec: TLS#tailnet-name
#[test]
fn only_a_discovered_site_ingress_makes_a_tailnet_name() {
    let db = db();
    site_ingress(&db, "manual", "a.tailnet.ts.net", TlsProvider::Auto);
    assert!(!only(&db).tailnet);
    tailnet_ingress(&db, "node", "node.tailnet.ts.net");
    let sites = list(&db).unwrap();
    let node = sites.iter().find(|s| s.name.as_str() == "node").unwrap();
    assert!(node.tailnet);
}

// spec: TLS#policies
// spec: TLS#conflicting-pins
#[test]
fn an_exact_policy_is_refused_where_the_hostname_is_pinned_otherwise() {
    let db = db();
    site_ingress(&db, "auto", "auto.example.com", TlsProvider::Auto);
    let portal = site_ingress(&db, "portal", "portal.example.com", TlsProvider::Internal);
    tailnet_ingress(&db, "node", "node.tailnet.ts.net");
    let refused = |pattern: &str, strategy| policy_refused(&db, pattern, strategy).unwrap();

    assert_eq!(
        refused("Portal.example.com", Strategy::Canopy),
        Some(PinRefused::SiteIngress {
            name: portal,
            hostname: "portal.example.com".to_owned(),
            strategy: Strategy::Internal,
        }),
        "attached or not, so that attaching to it brings no conflict about"
    );
    assert_eq!(refused("portal.example.com", Strategy::Internal), None);
    assert_eq!(refused("auto.example.com", Strategy::Canopy), None);
    assert_eq!(
        refused("*.example.com", Strategy::Canopy),
        None,
        "a wildcard gives way to the site ingress"
    );
    assert!(matches!(
        refused("node.tailnet.ts.net", Strategy::Internal),
        Some(PinRefused::TailnetName { .. })
    ));
    assert!(matches!(
        refused("db.internal", Strategy::Http01),
        Some(PinRefused::InternalName { .. })
    ));
    assert_eq!(refused("db.internal", Strategy::Internal), None);
    assert_eq!(refused("*.internal", Strategy::Canopy), None);
}

// spec: SITE#tls-provisioning-modes
// spec: TLS#conflicting-pins
#[test]
fn a_mode_is_refused_where_the_hostname_is_pinned_otherwise() {
    let db = db();
    store::set_policy(&db, "policy.example.com", Strategy::Canopy, None).unwrap();
    store::set_policy(&db, "*.example.com", Strategy::Http01, None).unwrap();
    let other = site_ingress(&db, "other", "shared.example.com", TlsProvider::Internal);
    let mine = SiteIngressName::new("mine").unwrap();
    let refused = |hostname: &str, mode| mode_refused(&db, &mine, hostname, mode).unwrap();

    assert_eq!(
        refused("policy.example.com", TlsProvider::Internal),
        Some(PinRefused::Policy {
            hostname: "policy.example.com".to_owned(),
            strategy: Strategy::Canopy,
        })
    );
    assert_eq!(refused("policy.example.com", TlsProvider::Canopy), None);
    assert_eq!(refused("other.example.com", TlsProvider::Internal), None);
    assert!(matches!(
        refused("shared.example.com", TlsProvider::Canopy),
        Some(PinRefused::SiteIngress { name, .. }) if name == other
    ));
    for mode in [TlsProvider::Auto, TlsProvider::None] {
        assert_eq!(refused("shared.example.com", mode), None, "it pins nothing");
    }
    assert!(matches!(
        refused("db.internal", TlsProvider::Acme),
        Some(PinRefused::InternalName { .. })
    ));
    assert_eq!(
        mode_refused(&db, &other, "shared.example.com", TlsProvider::Canopy).unwrap(),
        None,
        "changing its own mode is not a conflict with itself"
    );
}
