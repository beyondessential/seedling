use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use super::SiteServiceEndpoint;
use crate::{runtime::nat64_prefix::synth_v4, system::mesh_link};

/// Classification of a `remote_host` string.
///
/// Site service endpoints accept four shapes; everything past validation in
/// the OI/CLI layer falls into one of these. Anything else has been rejected
/// upstream — but we still treat unparseable input as `Dns` of one final
/// failed lookup, because the DB column carries no shape constraint and a
/// migrated-in row could otherwise crash reconcile.
// spec: SITE#endpoint-addressing
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKind {
    Ipv6(Ipv6Addr),
    Ipv4(Ipv4Addr),
    Dns(String),
    /// The mesh name of a node.
    // spec: MADR#mesh-names
    Mesh,
}

impl HostKind {
    /// Classify a `remote_host` string. IPv6 and IPv4 literals are recognised;
    /// anything else is treated as a DNS name (further validity is an OI/CLI
    /// concern, not the reconciler's).
    pub fn classify(host: &str) -> Self {
        if let Ok(v6) = host.parse::<Ipv6Addr>() {
            Self::Ipv6(v6)
        } else if let Ok(v4) = host.parse::<Ipv4Addr>() {
            Self::Ipv4(v4)
        } else if is_mesh_name(host) {
            Self::Mesh
        } else {
            Self::Dns(host.to_owned())
        }
    }
}

/// Lookup result for a DNS-named endpoint. The resolver task populates this
/// per host; consumers read it through [`HostnameLookup`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostnameLookupResult {
    pub aaaa: Vec<Ipv6Addr>,
    pub a: Vec<Ipv4Addr>,
    /// True when the most recent lookup attempt failed and we have no
    /// previously cached records to fall back to. The reconciler treats this
    /// as `Unresolved`.
    pub failed: bool,
}

/// Read-only access to the resolver cache. The reconciler builds a
/// [`ResolveCtx`] each tick that holds a borrow of the live cache; tests use
/// the simple [`StaticHostnameLookup`] in this module.
pub trait HostnameLookup {
    fn lookup(&self, host: &str) -> Option<HostnameLookupResult>;
}

/// Always-empty `HostnameLookup`. Used when the daemon failed to read system
/// DNS config and the live resolver cache isn't available — every name
/// resolves to `Unresolved::NotInCache`.
pub struct EmptyLookup;

impl HostnameLookup for EmptyLookup {
    fn lookup(&self, _host: &str) -> Option<HostnameLookupResult> {
        None
    }
}

/// Per-tick resolution inputs. Built in the reconciler from the active NAT64
/// flag, the host's IPv6 egress probe result, and a borrow of the resolver
/// cache.
pub struct ResolveCtx<'a> {
    pub nat64_active: bool,
    pub has_ipv6_egress: bool,
    pub resolver: &'a dyn HostnameLookup,
    /// The nodes with a link that the host does not trust, or nothing while the
    /// mesh process cannot be asked.
    // spec: SITE#endpoint-addressing
    pub untrusted: Option<&'a BTreeSet<String>>,
}

/// Outcome of resolving a single endpoint's `remote_host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveOutcome {
    /// One or more IPv6-routable addresses suitable for the data plane. The
    /// addresses are either native AAAA or the NAT64 synthesis of A records;
    /// the data plane treats both identically.
    Routable(Vec<Ipv6Addr>),
    /// `remote_host` parses but routing is impossible from this host: NAT64
    /// is required (v4 literal or A-only DNS) but unavailable.
    Unroutable { reason: UnroutableReason },
    /// DNS resolution has not produced any usable records yet, or has failed.
    Unresolved { reason: UnresolvedReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnroutableReason {
    /// IPv4 literal or A-only DNS name on a host where NAT64 is not active.
    NeedsNat64ButDisabled,
    /// AAAA records only, and this host has no IPv6 egress — so there is no
    /// IPv4 fallback to reach instead. NAT64 is irrelevant here: it
    /// translates v6 to v4, and the problem is the other direction.
    NoIpv6Egress,
    /// A link to a node that this host is not in a mesh with, or doesn't trust.
    NeedsTrustedNode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnresolvedReason {
    /// The hostname has not yet been queried (resolver hasn't run).
    NotInCache,
    /// The most recent lookup failed and there is no prior cached result to
    /// fall back to.
    LookupFailed,
}

/// Resolve a single endpoint into the data-plane address list (or
/// a structured failure). See `SITE#endpoint-addressing`.
// spec: SITE#endpoint-addressing
pub fn resolve_endpoint(endpoint: &SiteServiceEndpoint, ctx: &ResolveCtx<'_>) -> ResolveOutcome {
    match HostKind::classify(&endpoint.remote_host) {
        HostKind::Mesh => resolve_link(endpoint, ctx),
        // Only a link holds the traffic to one node.
        HostKind::Ipv6(v6) if mesh_link::MESH_PREFIX.contains(&v6) => ResolveOutcome::Unroutable {
            reason: UnroutableReason::NeedsTrustedNode,
        },
        HostKind::Ipv6(v6) if ctx.has_ipv6_egress => ResolveOutcome::Routable(vec![v6]),
        HostKind::Ipv6(_) => ResolveOutcome::Unroutable {
            reason: UnroutableReason::NoIpv6Egress,
        },
        HostKind::Ipv4(v4) => {
            if ctx.nat64_active {
                ResolveOutcome::Routable(vec![synth_v4(v4)])
            } else {
                ResolveOutcome::Unroutable {
                    reason: UnroutableReason::NeedsNat64ButDisabled,
                }
            }
        }
        HostKind::Dns(name) => resolve_dns(&name, ctx),
    }
}

/// The address of the node recorded with a link, whichever its mesh name could
/// stand for.
// spec: SITE#mesh-endpoints
fn resolve_link(endpoint: &SiteServiceEndpoint, ctx: &ResolveCtx<'_>) -> ResolveOutcome {
    let trusted = |node: &&String| ctx.untrusted.is_none_or(|not| !not.contains(*node));
    let node = endpoint.node_id.as_ref().filter(trusted);
    match node.and_then(|node| mesh_link::address_of(node)) {
        Some(address) => ResolveOutcome::Routable(vec![address]),
        None => ResolveOutcome::Unroutable {
            reason: UnroutableReason::NeedsTrustedNode,
        },
    }
}

fn is_mesh_name(host: &str) -> bool {
    host.to_ascii_lowercase().ends_with(".mesh.internal")
}

/// The addresses at which the host itself reaches an endpoint, an IPv4 one as
/// it is.
// spec: SITE#endpoint-addressing
pub fn native_addresses(
    host: &str,
    has_ipv6_egress: bool,
    names: Option<&dyn HostnameLookup>,
) -> Vec<IpAddr> {
    match HostKind::classify(host) {
        HostKind::Ipv6(v6) if has_ipv6_egress && !mesh_link::MESH_PREFIX.contains(&v6) => {
            vec![v6.into()]
        }
        HostKind::Ipv4(v4) => vec![v4.into()],
        HostKind::Dns(name) => {
            let found = names.and_then(|names| names.lookup(&name));
            let found = found.unwrap_or_default();
            if has_ipv6_egress && !found.aaaa.is_empty() {
                found.aaaa.into_iter().map(IpAddr::V6).collect()
            } else {
                found.a.into_iter().map(IpAddr::V4).collect()
            }
        }
        HostKind::Ipv6(_) | HostKind::Mesh => Vec::new(),
    }
}

fn resolve_dns(name: &str, ctx: &ResolveCtx<'_>) -> ResolveOutcome {
    let Some(result) = ctx.resolver.lookup(name) else {
        return ResolveOutcome::Unresolved {
            reason: UnresolvedReason::NotInCache,
        };
    };

    // AAAA first when the host has IPv6 egress: prefer native v6 over
    // NAT64-synthesised v6 so we don't push dual-stack traffic through the
    // translator unnecessarily. On hosts without v6 egress, AAAA records
    // would route to a dead path — ignore them and use NAT64 for any A
    // records instead.
    if ctx.has_ipv6_egress && !result.aaaa.is_empty() {
        return ResolveOutcome::Routable(result.aaaa.clone());
    }

    if !result.a.is_empty() {
        if ctx.nat64_active {
            return ResolveOutcome::Routable(result.a.iter().copied().map(synth_v4).collect());
        }
        return ResolveOutcome::Unroutable {
            reason: UnroutableReason::NeedsNat64ButDisabled,
        };
    }

    // No A records, and either no AAAA records at all or none we can reach.
    if !result.aaaa.is_empty() {
        // AAAA records but no v6 egress, and no A records to fall back to.
        // This used to report `NeedsNat64ButDisabled`, so the operator was
        // told the endpoint "requires NAT64 but NAT64 is not active" even
        // when NAT64 was active — it cannot help here, since it translates
        // v6 to v4 and what is missing is v6 egress.
        return ResolveOutcome::Unroutable {
            reason: UnroutableReason::NoIpv6Egress,
        };
    }

    if result.failed {
        ResolveOutcome::Unresolved {
            reason: UnresolvedReason::LookupFailed,
        }
    } else {
        ResolveOutcome::Unresolved {
            reason: UnresolvedReason::NotInCache,
        }
    }
}

/// Convenience: also surface the IpAddr form for callers that compose into
/// `(Ipv6Addr, port)` tuples for the data plane.
pub fn into_ip_addrs(outcome: &ResolveOutcome) -> Vec<IpAddr> {
    match outcome {
        ResolveOutcome::Routable(addrs) => addrs.iter().copied().map(IpAddr::V6).collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
pub use tests::{StaticHostnameLookup, to};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Test-only `HostnameLookup` backed by a `HashMap`. Hosts not in the map
    /// return `None` (i.e. `NotInCache`).
    #[derive(Debug, Default, Clone)]
    pub struct StaticHostnameLookup {
        pub entries: HashMap<String, HostnameLookupResult>,
    }

    impl StaticHostnameLookup {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn insert(&mut self, host: &str, aaaa: &[&str], a: &[&str], failed: bool) -> &mut Self {
            self.entries.insert(
                host.to_owned(),
                HostnameLookupResult {
                    aaaa: aaaa.iter().map(|s| s.parse().unwrap()).collect(),
                    a: a.iter().map(|s| s.parse().unwrap()).collect(),
                    failed,
                },
            );
            self
        }
    }

    impl HostnameLookup for StaticHostnameLookup {
        fn lookup(&self, host: &str) -> Option<HostnameLookupResult> {
            self.entries.get(host).cloned()
        }
    }

    fn ctx<'a>(nat64: bool, v6_egress: bool, resolver: &'a dyn HostnameLookup) -> ResolveCtx<'a> {
        ResolveCtx {
            nat64_active: nat64,
            has_ipv6_egress: v6_egress,
            resolver,
            untrusted: None,
        }
    }

    /// An endpoint at a host.
    pub fn to(host: &str) -> SiteServiceEndpoint {
        SiteServiceEndpoint {
            service_port: 5432,
            protocol: crate::runtime::site_services::SiteServiceProtocol::Tcp,
            remote_host: host.into(),
            remote_port: 5432,
            node_id: None,
        }
    }

    // spec: SITE#mesh-endpoints
    // spec: SITE#endpoint-addressing
    #[test]
    fn a_link_goes_to_its_recorded_node_alone_and_only_while_that_is_trusted() {
        let node = "7f000000000000010000000000000000000000000000000000000000000000ff";
        let r = StaticHostnameLookup::new();
        let link = SiteServiceEndpoint {
            node_id: Some(node.into()),
            ..to("Lusab-babad-babab-babab.Mesh.Internal")
        };
        assert!(link.is_link());
        let there = ResolveOutcome::Routable(vec!["fd6d:6573:6800:0:7f00::1".parse().unwrap()]);
        // Whatever ways out the host has.
        let mut ctx = ctx(false, false, &r);
        assert_eq!(resolve_endpoint(&link, &ctx), there);
        let others = BTreeSet::from(["another".to_owned()]);
        ctx.untrusted = Some(&others);
        assert_eq!(resolve_endpoint(&link, &ctx), there);

        let nowhere = ResolveOutcome::Unroutable {
            reason: UnroutableReason::NeedsTrustedNode,
        };
        let untrusted = BTreeSet::from([node.to_owned()]);
        ctx.untrusted = Some(&untrusted);
        assert_eq!(resolve_endpoint(&link, &ctx), nowhere);
        ctx.untrusted = None;
        ctx.has_ipv6_egress = true;
        for unrecorded in [link.remote_host.as_str(), "fd6d:6573:6800::7"] {
            assert_eq!(resolve_endpoint(&to(unrecorded), &ctx), nowhere);
        }
    }

    // spec: SITE#endpoint-addressing
    #[test]
    fn the_host_itself_uses_what_it_has_a_way_to() {
        let mut r = StaticHostnameLookup::new();
        r.insert("both.example", &["2001:db8::1"], &["192.0.2.1"], false);
        let of = |host, ipv6| native_addresses(host, ipv6, Some(&r));
        let v4: IpAddr = "192.0.2.1".parse().unwrap();
        let v6: IpAddr = "2001:db8::1".parse().unwrap();
        assert_eq!(of("both.example", false), [v4]);
        assert_eq!(of("both.example", true), [v6]);
        assert_eq!(of("192.0.2.1", false), [v4]);
        assert_eq!(of("2001:db8::1", true), [v6]);
        for nowhere in ["2001:db8::1", "a.mesh.internal", "unknown.example"] {
            assert!(of(nowhere, false).is_empty(), "{nowhere}");
        }
        assert!(of("fd6d:6573:6800::7", true).is_empty());
    }

    // spec: SITE#endpoint-addressing
    #[test]
    fn ipv6_literal_routes_natively_with_ipv6_egress_whatever_nat64_state() {
        let r = StaticHostnameLookup::new();
        for nat64 in [true, false] {
            let outcome = resolve_endpoint(&to("2001:db8::1"), &ctx(nat64, true, &r));
            assert_eq!(
                outcome,
                ResolveOutcome::Routable(vec!["2001:db8::1".parse().unwrap()])
            );
        }
    }

    // spec: SITE#endpoint-addressing
    #[test]
    fn ipv6_literal_is_unroutable_without_ipv6_egress() {
        let r = StaticHostnameLookup::new();
        for nat64 in [true, false] {
            let outcome = resolve_endpoint(&to("2001:db8::1"), &ctx(nat64, false, &r));
            assert_eq!(
                outcome,
                ResolveOutcome::Unroutable {
                    reason: UnroutableReason::NoIpv6Egress
                }
            );
        }
    }

    #[test]
    fn ipv4_literal_synthesised_when_nat64_active() {
        let r = StaticHostnameLookup::new();
        let outcome = resolve_endpoint(&to("192.0.2.10"), &ctx(true, false, &r));
        assert_eq!(
            outcome,
            ResolveOutcome::Routable(vec!["64:ff9b::c000:20a".parse().unwrap()])
        );
    }

    #[test]
    fn ipv4_literal_unroutable_without_nat64() {
        let r = StaticHostnameLookup::new();
        let outcome = resolve_endpoint(&to("192.0.2.10"), &ctx(false, false, &r));
        assert!(matches!(
            outcome,
            ResolveOutcome::Unroutable {
                reason: UnroutableReason::NeedsNat64ButDisabled
            }
        ));
    }

    #[test]
    fn dns_unknown_host_returns_not_in_cache() {
        let r = StaticHostnameLookup::new();
        let outcome = resolve_endpoint(&to("example.com"), &ctx(true, true, &r));
        assert!(matches!(
            outcome,
            ResolveOutcome::Unresolved {
                reason: UnresolvedReason::NotInCache
            }
        ));
    }

    #[test]
    fn dns_aaaa_preferred_when_v6_egress_present() {
        let mut r = StaticHostnameLookup::new();
        r.insert(
            "db.example.com",
            &["2001:db8::5", "2001:db8::6"],
            &["10.0.0.1"],
            false,
        );
        let outcome = resolve_endpoint(&to("db.example.com"), &ctx(true, true, &r));
        match outcome {
            ResolveOutcome::Routable(addrs) => {
                let mut sorted = addrs;
                sorted.sort();
                assert_eq!(
                    sorted,
                    vec![
                        "2001:db8::5".parse::<Ipv6Addr>().unwrap(),
                        "2001:db8::6".parse::<Ipv6Addr>().unwrap()
                    ]
                );
            }
            other => panic!("expected Routable, got {other:?}"),
        }
    }

    #[test]
    fn dns_a_only_with_nat64_synthesises() {
        let mut r = StaticHostnameLookup::new();
        r.insert("db.example.com", &[], &["10.0.0.1", "10.0.0.2"], false);
        let outcome = resolve_endpoint(&to("db.example.com"), &ctx(true, true, &r));
        match outcome {
            ResolveOutcome::Routable(addrs) => {
                let mut sorted = addrs;
                sorted.sort();
                assert_eq!(
                    sorted,
                    vec![
                        "64:ff9b::a00:1".parse::<Ipv6Addr>().unwrap(),
                        "64:ff9b::a00:2".parse::<Ipv6Addr>().unwrap()
                    ]
                );
            }
            other => panic!("expected Routable, got {other:?}"),
        }
    }

    #[test]
    fn dns_dual_stack_without_v6_egress_uses_a_via_nat64() {
        let mut r = StaticHostnameLookup::new();
        r.insert("db.example.com", &["2001:db8::5"], &["10.0.0.1"], false);
        let outcome = resolve_endpoint(&to("db.example.com"), &ctx(true, false, &r));
        assert_eq!(
            outcome,
            ResolveOutcome::Routable(vec!["64:ff9b::a00:1".parse().unwrap()])
        );
    }

    #[test]
    fn dns_a_only_without_nat64_unroutable() {
        let mut r = StaticHostnameLookup::new();
        r.insert("db.example.com", &[], &["10.0.0.1"], false);
        let outcome = resolve_endpoint(&to("db.example.com"), &ctx(false, true, &r));
        assert!(matches!(
            outcome,
            ResolveOutcome::Unroutable {
                reason: UnroutableReason::NeedsNat64ButDisabled
            }
        ));
    }

    // spec: SITE#endpoint-addressing
    // NAT64 is active in this case and cannot help: it translates v6 to v4,
    // and what is missing is v6 egress. Reporting `NeedsNat64ButDisabled`
    // told the operator to check a setting that was already on.
    #[test]
    fn dns_aaaa_only_without_v6_egress_blames_the_missing_egress() {
        let mut r = StaticHostnameLookup::new();
        r.insert("db.example.com", &["2001:db8::5"], &[], false);
        // No A fallback and no v6 egress → no path works.
        let outcome = resolve_endpoint(&to("db.example.com"), &ctx(true, false, &r));
        assert!(matches!(
            outcome,
            ResolveOutcome::Unroutable {
                reason: UnroutableReason::NoIpv6Egress
            }
        ));
    }

    #[test]
    fn dns_failed_with_no_records_is_unresolved() {
        let mut r = StaticHostnameLookup::new();
        r.insert("missing.example.com", &[], &[], true);
        let outcome = resolve_endpoint(&to("missing.example.com"), &ctx(true, true, &r));
        assert!(matches!(
            outcome,
            ResolveOutcome::Unresolved {
                reason: UnresolvedReason::LookupFailed
            }
        ));
    }
}
