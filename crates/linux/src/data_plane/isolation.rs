//! The isolation table: the packet rules that keep pods apart from one another
//! and from the host, and that limit who reaches the runtime's own endpoints.
//!
//! Every rule here depends only on the host prefix (and the runtime endpoint
//! and translator addresses derived from it), the fixed bridge and device
//! names and the NAT64 prefix, never on what any app contributes, so the table
//! is built from the host prefix alone. It is replaced wholesale in one batch, which the kernel applies
//! atomically, so the rules never lapse during a replace.

use std::{
    borrow::Cow,
    net::{Ipv4Addr, Ipv6Addr},
};

use ipnet::{Ipv4Net, Ipv6Net};
use nftables::{
    batch::Batch,
    expr::{CT, Expression, Fib, FibFlag, FibResult, MetaKey, NamedExpression, SetItem},
    schema::{FlushObject, NfCmd, NfListObject},
    stmt::{Match, NAT, NATFamily, Operator, Statement},
    types::{NfChainType, NfHook},
};

use seedling_core::{
    runtime::nat64_prefix::{NAT64_PREFIX_NET, synth_v4},
    system::{
        CERTIFICATE_ENDPOINT_PORT, PROXY_BRIDGE, RESOLVER_BRIDGE,
        mesh_link::{LINK_ENDPOINT, MESH_LINK, MESH_PREFIX},
        proxy_bridge_gateway,
        resolver::{DNS_RELAY_PORT, resolver_addr, resolver_gateway_addr},
        translator::{
            POD_SOURCE_V4, TRANSLATOR_LINK, mount_source_v6, pod_source_v6, translator_network_v4,
        },
    },
};

use super::nft::{
    NFPROTO_IPV4, NFPROTO_IPV6, PRIO_SRCNAT, base_chain, match_ct_translated, match_eq,
    match_meta_eq, match_metadata_endpoint, match_metadata_port, match_nfproto,
    match_not_pod_bridge, match_pod_bridge, meta, payload_expr, prefix_expr, rule_obj, table,
};

pub(super) const TABLE: &str = "seedling_isolation";
pub(super) const CHAIN_SOURCES: &str = "pod_sources";
pub(super) const CHAIN_NAT64_SOURCES: &str = "nat64_sources";
pub(super) const CHAIN_FORWARD: &str = "forwarding";
pub(super) const CHAIN_TO_HOST: &str = "to_host";
pub(super) const CHAIN_NAT64_DROPS: &str = "nat64_drops";
pub(super) const CHAIN_PROXY_SOURCES: &str = "proxy_sources";
pub(super) const CHAIN_MESH_ARRIVING: &str = "mesh_arriving";
pub(super) const CHAIN_MESH_FROM_HOST: &str = "mesh_from_host";
pub(super) const CHAIN_MESH_LEAVING: &str = "mesh_leaving";

const PRIO_RAW: i32 = -300;
/// Once the connection a packet is of is known, and before its destination is
/// rewritten, so that a rule here sees where the sender addressed it.
const PRIO_MANGLE: i32 = -150;
const PRIO_FILTER: i32 = 0;
/// Ahead of the container network backend's own source translation, which
/// masquerades whatever leaves a network's subnet at the standard srcnat
/// priority.
const PRIO_BEFORE_SRCNAT: i32 = PRIO_SRCNAT - 1;

/// A base chain: its name, type, hook, priority and rules.
type ChainSpec = (
    &'static str,
    NfChainType,
    NfHook,
    i32,
    Vec<Vec<Statement<'static>>>,
);

/// The batch that installs the isolation table, or replaces it with the same
/// rules.
pub(super) fn isolation_batch(host_prefix: &Ipv6Net) -> Batch<'static> {
    let mut batch = Batch::new();
    batch.add(NfListObject::Table(table(TABLE)));
    batch.add_cmd(NfCmd::Flush(FlushObject::Table(table(TABLE))));
    let chains: [ChainSpec; 9] = [
        (
            CHAIN_SOURCES,
            NfChainType::Filter,
            NfHook::Prerouting,
            PRIO_RAW,
            pod_source_rules(host_prefix),
        ),
        (
            CHAIN_MESH_ARRIVING,
            NfChainType::Filter,
            NfHook::Prerouting,
            PRIO_MANGLE,
            mesh_arriving_rules(),
        ),
        (
            CHAIN_MESH_FROM_HOST,
            NfChainType::Filter,
            NfHook::Output,
            PRIO_MANGLE,
            mesh_from_host_rules(),
        ),
        (
            CHAIN_MESH_LEAVING,
            NfChainType::Filter,
            NfHook::Postrouting,
            PRIO_FILTER,
            mesh_leaving_rules(),
        ),
        (
            CHAIN_FORWARD,
            NfChainType::Filter,
            NfHook::Forward,
            PRIO_FILTER,
            forwarding_rules(host_prefix),
        ),
        (
            CHAIN_TO_HOST,
            NfChainType::Filter,
            NfHook::Input,
            PRIO_FILTER,
            to_host_rules(host_prefix),
        ),
        (
            CHAIN_NAT64_DROPS,
            NfChainType::Filter,
            NfHook::Postrouting,
            PRIO_FILTER,
            nat64_drop_rules(),
        ),
        (
            CHAIN_NAT64_SOURCES,
            NfChainType::NAT,
            NfHook::Postrouting,
            PRIO_SRCNAT,
            nat64_source_rules(host_prefix),
        ),
        (
            CHAIN_PROXY_SOURCES,
            NfChainType::NAT,
            NfHook::Postrouting,
            PRIO_BEFORE_SRCNAT,
            kept_source_rules(),
        ),
    ];
    for (name, kind, hook, prio, rules) in chains {
        batch.add(base_chain(TABLE, name, kind, hook, prio));
        for stmts in rules {
            batch.add(rule_obj(TABLE, name, stmts));
        }
    }
    batch
}

pub(super) fn pod_source_rules(host_prefix: &Ipv6Net) -> Vec<Vec<Statement<'static>>> {
    vec![
        // spec: INFRA#pod-network-sources
        // A host-prefix source must arrive on the interface its route points
        // at, which puts each pod network's prefix on its own bridge.
        vec![
            match_meta_neq(MetaKey::Iifname, "lo"),
            match_eq(payload_expr("ip6", "saddr"), host_prefix_expr(host_prefix)),
            match_eq(
                Expression::Named(NamedExpression::Fib(Fib {
                    result: FibResult::Oif,
                    flags: [FibFlag::Saddr, FibFlag::Iif].into_iter().collect(),
                })),
                Expression::Boolean(false),
            ),
            Statement::Drop(None),
        ],
        // spec: NAT64#translator-addresses
        // A source in the translator network's IPv4 side must arrive on the
        // interface its route points at. While the translator is set up that
        // is its own device, so the sources it gives pod and mount traffic,
        // which the rules on the host read, cannot be forged from anywhere
        // else. The check is on the route, not the device's name: another
        // translator on the host, such as a 464XLAT client, routes the same
        // prefix to its own device, and its own traffic passes. With no
        // translator up, a default route covers the prefix and nothing is
        // dropped, as there is then nothing to forge.
        vec![
            match_nfproto(NFPROTO_IPV4),
            match_eq(
                payload_expr("ip", "saddr"),
                v4_prefix_expr(translator_network_v4()),
            ),
            match_eq(
                Expression::Named(NamedExpression::Fib(Fib {
                    result: FibResult::Oif,
                    flags: [FibFlag::Saddr, FibFlag::Iif].into_iter().collect(),
                })),
                Expression::Boolean(false),
            ),
            Statement::Drop(None),
        ],
        // spec: INFRA#pod-network-sources
        vec![
            match_pod_bridge(MetaKey::Iifname),
            match_nfproto(NFPROTO_IPV4),
            Statement::Drop(None),
        ],
        // spec: INFRA#pod-network-sources
        vec![
            match_pod_bridge(MetaKey::Iifname),
            Statement::Match(Match {
                left: payload_expr("ip6", "saddr"),
                right: Expression::Named(NamedExpression::Set(vec![
                    SetItem::Element(host_prefix_expr(host_prefix)),
                    SetItem::Element(Expression::String(Cow::Borrowed("::"))),
                    SetItem::Element(prefix_expr("fe80::".to_owned(), 10)),
                ])),
                op: Operator::NEQ,
            }),
            Statement::Drop(None),
        ],
    ]
}

/// Pod traffic leaving for the translator is source-translated to the pod
/// source, or the mount source for a connection a mount translation
/// rewrote, so the translator maps it to an IPv4 address that says which it
/// was; and what the translator sends off the host is masqueraded.
// spec: INFRA#pod-traffic-to-the-host
// spec: NAT64#translator
pub(super) fn nat64_source_rules(host_prefix: &Ipv6Net) -> Vec<Vec<Statement<'static>>> {
    let to_translator = || {
        vec![
            match_pod_bridge(MetaKey::Iifname),
            match_meta_eq(MetaKey::Oifname, TRANSLATOR_LINK),
            match_eq(payload_expr("ip6", "daddr"), nat64_prefix_expr()),
        ]
    };
    let mut mount = to_translator();
    mount.extend([
        match_ct_translated(),
        snat(NATFamily::IP6, mount_source_v6(host_prefix).to_string()),
    ]);
    let mut pod = to_translator();
    pod.push(snat(NATFamily::IP6, pod_source_v6(host_prefix).to_string()));
    vec![
        mount,
        pod,
        // spec: NAT64#translator
        // Traffic the translator sends off the host leaves from the address
        // the host would itself use; traffic for the host itself keeps its
        // translator-network source, which the rules on the input hook read.
        //
        // Only what arrives on the translator's own device is the translator's:
        // the table is in force whether or not the translator is set up, and
        // another translator on the host, such as a 464XLAT client, uses the
        // same IPv4 prefix.
        vec![
            match_nfproto(NFPROTO_IPV4),
            match_meta_eq(MetaKey::Iifname, TRANSLATOR_LINK),
            match_eq(
                payload_expr("ip", "saddr"),
                v4_prefix_expr(translator_network_v4()),
            ),
            Statement::Match(Match {
                left: meta(MetaKey::Oifname),
                right: Expression::String(Cow::Borrowed(TRANSLATOR_LINK)),
                op: Operator::NEQ,
            }),
            Statement::Masquerade(None),
        ],
    ]
}

/// What arrives from elsewhere for the mesh, or claiming to come from it.
///
/// A link's packets are still addressed to the mount or service whose
/// translation is about to rewrite them, so whatever is addressed to the mesh
/// here was not sent through one.
// spec: INFRA#mesh-addresses
// spec: MADR#mesh-addresses
pub(super) fn mesh_arriving_rules() -> Vec<Vec<Statement<'static>>> {
    let mut rules = vec![
        vec![
            match_ct_state_established_related(),
            Statement::Accept(None),
        ],
        vec![
            match_pod_bridge(MetaKey::Iifname),
            match_eq(
                payload_expr("ip6", "daddr"),
                Expression::String(Cow::Owned(LINK_ENDPOINT.ip().to_string())),
            ),
            match_eq(
                payload_expr("tcp", "dport"),
                Expression::Number(LINK_ENDPOINT.port().into()),
            ),
            Statement::Accept(None),
        ],
        // The mesh process speaks for nodes of the mesh alone.
        vec![
            match_meta_eq(MetaKey::Iifname, MESH_LINK),
            match_nfproto(NFPROTO_IPV6),
            Statement::Match(Match {
                left: payload_expr("ip6", "saddr"),
                right: mesh_prefix_expr(),
                op: Operator::NEQ,
            }),
            Statement::Drop(None),
        ],
        vec![
            match_meta_neq(MetaKey::Iifname, MESH_LINK),
            match_eq(payload_expr("ip6", "saddr"), mesh_prefix_expr()),
            Statement::Drop(None),
        ],
    ];
    rules.push(to_mesh_dropped());
    rules
}

/// What the host itself sends to the mesh or from an address in it.
// spec: INFRA#mesh-addresses
pub(super) fn mesh_from_host_rules() -> Vec<Vec<Statement<'static>>> {
    vec![
        vec![
            match_ct_state_established_related(),
            Statement::Accept(None),
        ],
        vec![
            match_eq(payload_expr("ip6", "saddr"), mesh_prefix_expr()),
            Statement::Drop(None),
        ],
        to_mesh_dropped(),
    ]
}

fn to_mesh_dropped() -> Vec<Statement<'static>> {
    vec![
        match_eq(payload_expr("ip6", "daddr"), mesh_prefix_expr()),
        Statement::Drop(None),
    ]
}

/// Without its device, the mesh prefix would follow the host's default route.
// spec: INFRA#mesh-addresses
pub(super) fn mesh_leaving_rules() -> Vec<Vec<Statement<'static>>> {
    vec![vec![
        match_meta_neq(MetaKey::Oifname, MESH_LINK),
        match_eq(payload_expr("ip6", "daddr"), mesh_prefix_expr()),
        Statement::Drop(None),
    ]]
}

/// Proxy traffic into a pod network keeps the proxy's own address, and that of
/// a link keeps the address of whoever uses it.
///
/// The first source translation a connection meets is the one it keeps, so
/// translating the source to itself here, ahead of the container network
/// backend's masquerade, leaves the source as it was sent.
// spec: INFRA#forwarding-policy
pub(super) fn kept_source_rules() -> Vec<Vec<Statement<'static>>> {
    let to_itself = || {
        Statement::SNAT(Some(NAT {
            addr: Some(payload_expr("ip6", "saddr")),
            family: Some(NATFamily::IP6),
            port: None,
            flags: None,
        }))
    };
    vec![
        vec![
            match_nfproto(NFPROTO_IPV6),
            match_meta_eq(MetaKey::Iifname, PROXY_BRIDGE),
            match_pod_bridge(MetaKey::Oifname),
            to_itself(),
        ],
        // The device has no address to give it instead.
        vec![
            match_nfproto(NFPROTO_IPV6),
            match_meta_eq(MetaKey::Oifname, MESH_LINK),
            to_itself(),
        ],
    ]
}

pub(super) fn forwarding_rules(host_prefix: &Ipv6Net) -> Vec<Vec<Statement<'static>>> {
    let resolver = resolver_addr(host_prefix).to_string();
    let to_resolver = |proto: &'static str| {
        vec![
            match_eq(payload_expr("ip6", "saddr"), host_prefix_expr(host_prefix)),
            match_eq(
                payload_expr("ip6", "daddr"),
                Expression::String(Cow::Owned(resolver.clone())),
            ),
            match_eq(payload_expr(proto, "dport"), Expression::Number(53)),
            Statement::Accept(None),
        ]
    };
    vec![
        // spec: NAT64#translator
        // spec: INFRA#forwarding-policy
        // Loopback and link-local IPv4 destinations never reach the
        // translator: the latter hold cloud instance metadata services.
        vec![
            match_eq(
                payload_expr("ip6", "daddr"),
                Expression::Named(NamedExpression::Set(
                    untranslated_destinations()
                        .into_iter()
                        .map(|net| SetItem::Element(nat64_expr(net)))
                        .collect(),
                )),
            ),
            Statement::Drop(None),
        ],
        // spec: INFRA#forwarding-policy
        vec![
            match_ct_state_established_related(),
            Statement::Accept(None),
        ],
        // spec: INFRA#forwarding-policy
        vec![match_ct_translated(), Statement::Accept(None)],
        // spec: INFRA#mesh-addresses
        // The mesh process reaches nothing but the services whose translation
        // has just rewritten its packets.
        vec![
            match_meta_eq(MetaKey::Iifname, MESH_LINK),
            Statement::Drop(None),
        ],
        // spec: INFRA#forwarding-policy
        vec![
            match_meta_eq(MetaKey::Iifname, PROXY_BRIDGE),
            Statement::Accept(None),
        ],
        // spec: INFRA#forwarding-policy
        to_resolver("tcp"),
        to_resolver("udp"),
        // spec: INFRA#forwarding-policy
        vec![
            match_eq(payload_expr("ip6", "daddr"), host_prefix_expr(host_prefix)),
            Statement::Drop(None),
        ],
    ]
}

pub(super) fn to_host_rules(host_prefix: &Ipv6Net) -> Vec<Vec<Statement<'static>>> {
    // A host accepts traffic for its addresses on any interface, so what may
    // reach an endpoint is decided by where it arrives. The host's own traffic
    // to its addresses arrives over loopback.
    let only_from = |bridge: &'static str, gateway: Ipv6Addr, proto: &'static str, port: u16| {
        vec![
            Statement::Match(Match {
                left: meta(MetaKey::Iifname),
                right: Expression::Named(NamedExpression::Set(vec![
                    SetItem::Element(Expression::String(Cow::Borrowed(bridge))),
                    SetItem::Element(Expression::String(Cow::Borrowed("lo"))),
                ])),
                op: Operator::NEQ,
            }),
            match_eq(
                payload_expr("ip6", "daddr"),
                Expression::String(Cow::Owned(gateway.to_string())),
            ),
            match_eq(
                payload_expr(proto, "dport"),
                Expression::Number(port.into()),
            ),
            Statement::Drop(None),
        ]
    };
    let certificates = proxy_bridge_gateway(host_prefix);
    let dns_relay = resolver_gateway_addr(host_prefix);
    vec![
        // Ahead of every accept, as a mount's translated connection is
        // accepted below wherever it leads.
        // spec: INFRA#access-to-runtime-endpoints
        // spec: TLS#serving
        only_from(PROXY_BRIDGE, certificates, "tcp", CERTIFICATE_ENDPOINT_PORT),
        // spec: INFRA#access-to-runtime-endpoints
        only_from(RESOLVER_BRIDGE, dns_relay, "tcp", DNS_RELAY_PORT),
        only_from(RESOLVER_BRIDGE, dns_relay, "udp", DNS_RELAY_PORT),
        // spec: INFRA#metadata-endpoint-addressing
        // Traffic from the network, and the host's own, which reaches the
        // host's addresses over loopback, never reaches the endpoint.
        vec![
            match_not_pod_bridge(MetaKey::Iifname),
            match_metadata_endpoint(host_prefix),
            Statement::Drop(None),
        ],
        // spec: INFRA#mesh-addresses
        vec![
            match_meta_eq(MetaKey::Iifname, MESH_LINK),
            match_ct_state_established_related(),
            Statement::Accept(None),
        ],
        vec![
            match_meta_eq(MetaKey::Iifname, MESH_LINK),
            Statement::Drop(None),
        ],
        // spec: INFRA#pod-traffic-to-the-host
        vec![
            match_pod_bridge(MetaKey::Iifname),
            match_ct_state_established_related(),
            Statement::Accept(None),
        ],
        // spec: INFRA#pod-traffic-to-the-host
        vec![
            match_pod_bridge(MetaKey::Iifname),
            match_ct_translated(),
            Statement::Accept(None),
        ],
        // spec: INFRA#pod-traffic-to-the-host
        vec![
            match_pod_bridge(MetaKey::Iifname),
            match_eq(
                payload_expr("icmpv6", "type"),
                Expression::Named(NamedExpression::Set(
                    // Router solicitation, neighbour solicitation and
                    // neighbour advertisement.
                    [133, 135, 136]
                        .into_iter()
                        .map(|t| SetItem::Element(Expression::Number(t)))
                        .collect(),
                )),
            ),
            Statement::Accept(None),
        ],
        // spec: INFRA#pod-traffic-to-the-host
        // spec: INFRA#metadata-endpoint-addressing
        vec![
            match_pod_bridge(MetaKey::Iifname),
            match_metadata_endpoint(host_prefix),
            match_metadata_port(),
            Statement::Accept(None),
        ],
        // spec: INFRA#pod-traffic-to-the-host
        vec![match_pod_bridge(MetaKey::Iifname), Statement::Drop(None)],
        // spec: INFRA#pod-traffic-to-the-host
        vec![
            match_meta_eq(MetaKey::Iifname, TRANSLATOR_LINK),
            match_ct_state_established_related(),
            Statement::Accept(None),
        ],
        // spec: INFRA#pod-traffic-to-the-host
        // A pod's traffic the translator delivers to one of the host's IPv4
        // addresses comes from the pod source; a mount's, from the mount
        // source, is let through.
        vec![
            match_nfproto(NFPROTO_IPV4),
            match_meta_eq(MetaKey::Iifname, TRANSLATOR_LINK),
            match_eq(payload_expr("ip", "saddr"), v4_expr(POD_SOURCE_V4)),
            Statement::Drop(None),
        ],
    ]
}

pub(super) fn nat64_drop_rules() -> Vec<Vec<Statement<'static>>> {
    vec![
        // spec: INFRA#pod-traffic-to-the-host
        vec![
            match_nfproto(NFPROTO_IPV4),
            match_meta_eq(MetaKey::Iifname, TRANSLATOR_LINK),
            match_eq(payload_expr("ip", "saddr"), v4_expr(POD_SOURCE_V4)),
            match_eq(
                meta(MetaKey::Oifname),
                Expression::Named(NamedExpression::Set(vec![
                    SetItem::Element(Expression::String(Cow::Borrowed(PROXY_BRIDGE))),
                    SetItem::Element(Expression::String(Cow::Borrowed(RESOLVER_BRIDGE))),
                ])),
            ),
            Statement::Drop(None),
        ],
        // spec: INFRA#forwarding-policy
        // spec: INFRA#pod-traffic-to-the-host
        // Only a pod addressing the translator network through the NAT64
        // prefix sends the translator's output straight back into it, towards
        // another pod.
        vec![
            match_nfproto(NFPROTO_IPV4),
            match_meta_eq(MetaKey::Iifname, TRANSLATOR_LINK),
            match_meta_eq(MetaKey::Oifname, TRANSLATOR_LINK),
            Statement::Drop(None),
        ],
    ]
}

/// The IPv4 destinations the translator never translates.
// spec: NAT64#translator
fn untranslated_destinations() -> [Ipv4Net; 2] {
    [
        Ipv4Net::new(Ipv4Addr::new(127, 0, 0, 0), 8).expect("valid IPv4 prefix"),
        Ipv4Net::new(Ipv4Addr::new(169, 254, 0, 0), 16).expect("valid IPv4 prefix"),
    ]
}

/// `net` in the NAT64 prefix, as a prefix expression.
fn nat64_expr(net: Ipv4Net) -> Expression<'static> {
    prefix_expr(
        synth_v4(net.network()).to_string(),
        NAT64_PREFIX_NET.prefix_len() + net.prefix_len(),
    )
}

fn nat64_prefix_expr() -> Expression<'static> {
    prefix_expr(
        NAT64_PREFIX_NET.network().to_string(),
        NAT64_PREFIX_NET.prefix_len(),
    )
}

fn v4_prefix_expr(net: Ipv4Net) -> Expression<'static> {
    prefix_expr(net.network().to_string(), net.prefix_len())
}

fn v4_expr(addr: Ipv4Addr) -> Expression<'static> {
    Expression::String(Cow::Owned(addr.to_string()))
}

fn snat(family: NATFamily, addr: String) -> Statement<'static> {
    Statement::SNAT(Some(NAT {
        addr: Some(Expression::String(Cow::Owned(addr))),
        family: Some(family),
        port: None,
        flags: None,
    }))
}

fn host_prefix_expr(host_prefix: &Ipv6Net) -> Expression<'static> {
    prefix_expr(host_prefix.network().to_string(), host_prefix.prefix_len())
}

fn mesh_prefix_expr() -> Expression<'static> {
    prefix_expr(MESH_PREFIX.network().to_string(), MESH_PREFIX.prefix_len())
}

fn match_meta_neq(key: MetaKey, value: &'static str) -> Statement<'static> {
    Statement::Match(Match {
        left: meta(key),
        right: Expression::String(Cow::Borrowed(value)),
        op: Operator::NEQ,
    })
}

/// `ct state { established, related }`.
pub(super) fn match_ct_state_established_related() -> Statement<'static> {
    Statement::Match(Match {
        left: Expression::Named(NamedExpression::CT(CT {
            key: Cow::Borrowed("state"),
            family: None,
            dir: None,
        })),
        right: Expression::List(vec![
            Expression::String(Cow::Borrowed("established")),
            Expression::String(Cow::Borrowed("related")),
        ]),
        op: Operator::IN,
    })
}
