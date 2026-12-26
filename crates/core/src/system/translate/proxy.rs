use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv6Addr,
};

use ipnet::Ipv6Net;

use crate::{
    defs::ingress::IngressDef,
    defs::resource::ResourceKind,
    runtime::identity::ResourceInstance,
    system::types::{
        HttpRedirect, ProxyConfig, ProxyListener, ProxyListenerProto, ProxyRoute,
        ProxyRouteHandler, RedirectSegment, RouteHeaderOps, RouteProxy, VirtualHost,
    },
};

/// A resolved upstream for one service.
///
/// `routes` lists the per-prefix HTTP routes declared by the BSL (each
/// `deployment.http(pod_port, svc.route(prefix))` binding), with upstreams
/// resolved to backend pod addresses so Caddy can do longest-prefix matching
/// and pick the right pod directly. Bypassing the service IP for HTTP is
/// the only way prefix routing can work — the service-IP path goes through
/// nftables ECMP DNAT which doesn't know about URL prefixes.
///
/// `service_ip` / `service_port` remain as a fallback for ingresses whose
/// backing service has no `http_bindings` at all (e.g. an HTTPS ingress
/// fronting a TCP-only service): in that case `routes` is empty and the
/// legacy single-`/` route through the service IP is emitted.
pub struct ServiceUpstream {
    pub routes: Vec<HttpForwardRoute>,
    /// The prefixes this service answers with a redirect rather than
    /// proxying. Declared on the service, so unlike `routes` these do not
    /// depend on a pod binding them.
    // spec: PRX#redirect-routes
    pub redirects: Vec<HttpRedirectRoute>,
    pub service_ip: Ipv6Addr,
    pub service_port: u16,
    /// Settings for the synthesised `/` route used when `routes` is empty.
    /// These are the service's own values, which is what that route takes.
    pub proxy: RouteProxy,
}

/// One HTTP route on a service: the URL prefix declared in BSL, plus the
/// concrete pod-IP upstreams backing that prefix on the current tick.
// spec: PRX#route-emission
#[derive(Debug, Clone)]
pub struct HttpForwardRoute {
    pub prefix: String,
    /// `ip:port` upstreams, one per backing pod observed running this tick.
    pub upstreams: Vec<String>,
    /// Compression and balancing resolved for this prefix.
    pub proxy: RouteProxy,
}

/// One redirect route on a service: the URL prefix declared in BSL, and what
/// the route answers requests under it with.
// spec: PRX#redirect-routes
#[derive(Debug, Clone)]
pub struct HttpRedirectRoute {
    pub prefix: String,
    pub target: Vec<RedirectSegment>,
    pub code: u16,
    /// The route's resolved response header operations. A redirect sends no
    /// request onward, so the request direction has nowhere to apply.
    // spec: PRX#header-operations
    pub headers: RouteHeaderOps,
}

/// Resolved redirect target for a site-ingress attachment. Used in place of
/// a `ServiceUpstream` when the attachment answers requests with an HTTP
/// redirect instead of forwarding them to a backing service.
pub struct RedirectTarget {
    pub url: String,
    pub code: u16,
    pub preserve_path: bool,
}

/// Derives the IPv6 address for a resource instance using the ULA encoding.
///
/// For a service this is only its first choice: the address it is reached at
/// is allocated and recorded by [`crate::runtime::service_addresses`], since a
/// derivation is unique only to a probability.
///
/// Address layout: `fd5e:edXX:XXXX:KKUU:UUUU:UUUU:UUUU:UUUU/128`
/// - Bytes  0–5 : node_prefix /48
/// - Byte   6   : `ResourceKind` discriminant (`KK`)
/// - Byte   7   : `uuid[0]` (`UU`)
/// - Bytes  8–15: `uuid[1..9]`
pub fn instance_ipv6(node_prefix: &Ipv6Net, instance: &ResourceInstance) -> Ipv6Addr {
    debug_assert_eq!(node_prefix.prefix_len(), 48, "node prefix must be /48");

    let prefix_bytes = node_prefix.network().octets();
    let uuid_bytes = instance.id.0.as_bytes();
    let kind_byte = instance.kind as u8;

    let mut addr = [0u8; 16];
    addr[..6].copy_from_slice(&prefix_bytes[..6]);
    addr[6] = kind_byte;
    addr[7] = uuid_bytes[0];
    addr[8..16].copy_from_slice(&uuid_bytes[1..9]);

    Ipv6Addr::from(addr)
}

/// The length of every pod network's prefix.
// spec: INFRA#pod-networks
pub const POD_NETWORK_PREFIX_LEN: u8 = 64;

/// The pod network /64 prefix for the pod network allocated `slot` of `kind`.
///
/// Prefix layout: `fd5e:edXX:XXXX:KKSS::/64`, where `KK` is the resource kind
/// and `SS` the slot [`crate::runtime::pod_networks`] allocated to the network.
/// Byte 6 is the kind discriminant that keeps pod /64s disjoint from the
/// service /128 space and from the `fffe` infrastructure addresses.
// spec: INFRA#pod-networks
pub fn pod_network_prefix(node_prefix: &Ipv6Net, kind: ResourceKind, slot: u8) -> Ipv6Net {
    debug_assert_eq!(node_prefix.prefix_len(), 48, "node prefix must be /48");

    let mut bytes = [0u8; 16];
    bytes[..6].copy_from_slice(&node_prefix.network().octets()[..6]);
    bytes[6] = kind as u8;
    bytes[7] = slot;
    Ipv6Net::new(Ipv6Addr::from(bytes), POD_NETWORK_PREFIX_LEN)
        .expect("a pod network's prefix length is a valid IPv6 prefix length")
}

/// Returns the node-wide mount endpoint address: `prefix[0..6]:fffe::1`.
///
/// Bytes 0–5 come from the first six octets of `prefix` (the node /48 part,
/// shared by all pod /64 prefixes derived from the same node).  Bytes 6–7
/// are fixed at `0xff, 0xfe` (the `fffe` infrastructure discriminant, above
/// the resource-kind range 0–9 and the proxy discriminant `0xff`).
/// Bytes 8–15 are zero except the last, which is `0x01`.
///
/// The address does not need to be assigned to any interface.  Containers
/// route it via the pod bridge gateway; nftables prerouting DNAT intercepts
/// it before any routing decision.
// spec: INFRA#mount-endpoint-addressing
pub fn node_mount_addr(prefix: &Ipv6Net) -> Ipv6Addr {
    let mut bytes = [0u8; 16];
    bytes[..6].copy_from_slice(&prefix.network().octets()[..6]);
    bytes[6] = 0xff;
    bytes[7] = 0xfe;
    bytes[15] = 0x01;
    Ipv6Addr::from(bytes)
}

/// Returns the node-wide metadata endpoint address: `prefix[0..6]:fffe::2`.
///
/// It sits beside the mount endpoint under the `fffe` infrastructure
/// discriminant. Unlike the mount endpoint it is one of the host's own
/// addresses: the runtime holds it on a host interface and serves the
/// endpoint there itself, with no translation.
// spec: INFRA#metadata-endpoint-addressing
pub fn node_metadata_addr(prefix: &Ipv6Net) -> Ipv6Addr {
    let mut bytes = node_mount_addr(prefix).octets();
    bytes[15] = 0x02;
    Ipv6Addr::from(bytes)
}

/// Builds the full `ProxyConfig` from the current set of active ingresses
/// and their resolved service upstreams or redirect targets.
///
/// The Ingress → Service → running-pod-instance resolution is performed by
/// the caller; this function receives already-resolved data.
pub fn build_proxy_config(
    forwards: &[(IngressDef, ServiceUpstream)],
    redirects: &[(IngressDef, RedirectTarget)],
) -> ProxyConfig {
    let mut listener_set: BTreeSet<ProxyListener> = BTreeSet::new();
    let mut vhosts: BTreeMap<(String, u16, bool), VirtualHost> = BTreeMap::new();

    for (ingress, upstream) in forwards {
        register_listeners(&mut listener_set, ingress);
        let vhost = ensure_vhost(&mut vhosts, ingress);
        // spec: PRX#route-emission
        // Prefer per-prefix routes when the BSL declared any: walk each route
        // declared by the service's http_bindings (longest prefix wins inside
        // Caddy) and emit a ProxyRoute pointing at the matching pod IPs. Fall
        // back to a single "/" route through the service IP when the service
        // has no http_bindings (TCP-only services fronted by an HTTPS
        // ingress, or a transient state where no pod has bound yet).
        // spec: PRX#redirect-routes
        // Emitted whether or not a pod binds anything: a redirect route is
        // declared on the service and answers for itself.
        for redirect in &upstream.redirects {
            vhost.routes.push(ProxyRoute {
                prefix: redirect.prefix.clone(),
                handler: ProxyRouteHandler::RouteRedirect {
                    target: redirect.target.clone(),
                    code: redirect.code,
                    headers: redirect.headers.clone(),
                },
            });
        }
        // spec: PRX#redirect-routes
        // Gated on the pod-bound routes alone. A redirect route sits above
        // this fallback rather than in place of it: routes are emitted
        // longest-prefix-first and terminal, and a redirect can never be
        // declared at `/`, so the fallback cannot shadow one. Suppressing it
        // because a redirect exists would take the catch-all away from a
        // service that is served through its routing pool — every path but
        // the redirected one would stop being answered.
        if upstream.routes.is_empty() {
            let upstream_url =
                format!("http://[{}]:{}", upstream.service_ip, upstream.service_port);
            vhost.routes.push(ProxyRoute {
                prefix: "/".to_string(),
                handler: ProxyRouteHandler::ReverseProxy {
                    upstreams: vec![upstream_url],
                    proxy: Box::new(upstream.proxy.clone()),
                },
            });
        } else {
            for route in &upstream.routes {
                let upstream_urls: Vec<String> = route
                    .upstreams
                    .iter()
                    .map(|u| format!("http://{u}"))
                    .collect();
                vhost.routes.push(ProxyRoute {
                    prefix: route.prefix.clone(),
                    handler: ProxyRouteHandler::ReverseProxy {
                        upstreams: upstream_urls,
                        proxy: Box::new(route.proxy.clone()),
                    },
                });
            }
        }
    }

    for (ingress, target) in redirects {
        register_listeners(&mut listener_set, ingress);
        let vhost = ensure_vhost(&mut vhosts, ingress);
        vhost.routes.push(ProxyRoute {
            prefix: "/".to_string(),
            handler: ProxyRouteHandler::Redirect {
                url: target.url.clone(),
                code: target.code,
                preserve_path: target.preserve_path,
            },
        });
    }

    ProxyConfig {
        listeners: listener_set.into_iter().collect(),
        virtual_hosts: vhosts.into_values().collect(),
        l4_routes: vec![],
        dtls_routes: vec![],
        warm_cert_hostnames: BTreeSet::new(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
    }
}

// spec: PRX#plaintext-ingresses
fn register_listeners(set: &mut BTreeSet<ProxyListener>, ingress: &IngressDef) {
    // An ingress serves HTTPS only when it terminates TLS *and* HTTP. HTTP
    // termination alone does not imply TLS: a site-ingress attachment whose
    // parent's TLS provisioning mode is `none` terminates HTTP as plaintext,
    // and so listens for HTTP and takes no QUIC listener (HTTP/3 is TLS-only).
    let is_https = ingress.tls && ingress.http_terminate.is_some();

    set.insert(ProxyListener {
        port: ingress.port.get(),
        proto: if is_https {
            ProxyListenerProto::Https
        } else {
            ProxyListenerProto::Http
        },
    });

    if is_https {
        set.insert(ProxyListener {
            port: ingress.port.get(),
            proto: ProxyListenerProto::Quic,
        });
    }

    if let Some(redirect) = &ingress.redirect {
        set.insert(ProxyListener {
            port: redirect.port.get(),
            proto: ProxyListenerProto::Http,
        });
    }
}

// spec: PRX#port-scope
// spec: PRX#plaintext-ingresses
// Vhosts are keyed by `(hostname, port, tls)`, not by hostname alone. The port
// keeps two ingresses for one hostname apart: merged by name, a public site
// and an admin endpoint on another port would share one route list and the
// first would answer on both. Termination stays in the key because one hostname
// may carry a plaintext ingress on one port and a TLS-terminating one on
// another, and each has to reach the listener matching its own termination;
// keying without it would merge them into a single vhost whose `tls_acme` is
// the OR of both, serving the plaintext routes from the HTTPS server and
// dropping them from the HTTP one.
fn ensure_vhost<'a>(
    vhosts: &'a mut BTreeMap<(String, u16, bool), VirtualHost>,
    ingress: &IngressDef,
) -> &'a mut VirtualHost {
    let vhost = vhosts
        .entry((ingress.hostname.clone(), ingress.port.get(), ingress.tls))
        .or_insert_with(|| VirtualHost {
            hostname: ingress.hostname.clone(),
            port: ingress.port.get(),
            tls_acme: ingress.tls,
            redirect: None,
            routes: vec![],
        });

    // spec: ING#redirect-to-https
    // A redirect is only declarable on an HTTPS-terminating ingress, so the
    // ingress's own port is the one serving this hostname over TLS.
    if let Some(redirect) = &ingress.redirect {
        vhost.redirect = Some(HttpRedirect {
            from_port: redirect.port.get(),
            to_port: ingress.port.get(),
            code: redirect.code,
        });
    }

    vhost
}

/// Augment a ProxyConfig with warm-cert hostnames collected from the per-app
/// `OperationProgress.warm_cert_hostnames` sets. Hostnames already present as a
/// vhost (i.e. routed) are skipped — Caddy's vhost-driven acquisition handles
/// those, and adding them to `automate` is redundant.
// spec: RT#certificate-warming
pub fn augment_with_warm_certs(config: &mut ProxyConfig, warm_hostnames: BTreeSet<String>) {
    let already_routed: BTreeSet<&str> = config
        .virtual_hosts
        .iter()
        .filter(|vh| vh.tls_acme)
        .map(|vh| vh.hostname.as_str())
        .collect();

    for host in warm_hostnames {
        if !already_routed.contains(host.as_str()) {
            config.warm_cert_hostnames.insert(host);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{defs::resource::ResourceKind, runtime::identity::InstanceId};

    fn test_prefix() -> Ipv6Net {
        "fd5e:ed12:3456::/48".parse().unwrap()
    }

    fn make_instance(kind: ResourceKind) -> ResourceInstance {
        ResourceInstance {
            id: InstanceId(uuid::Uuid::from_bytes([
                0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
                0x99, 0x00,
            ])),
            app: seedling_protocol::names::AppName::new("test").unwrap(),
            kind,
            name: Some("foo".into()),
            variant: crate::runtime::identity::InstanceVariant::Singleton,
            display_name: "test-foo".into(),
        }
    }

    #[test]
    fn instance_ipv6_embeds_node_prefix() {
        let prefix = test_prefix();
        let instance = make_instance(ResourceKind::Deployment);
        let addr = instance_ipv6(&prefix, &instance);
        let octets = addr.octets();
        // First 6 bytes must match the /48 prefix fd5e:ed12:3456
        assert_eq!(&octets[..6], &[0xfd, 0x5e, 0xed, 0x12, 0x34, 0x56]);
    }

    #[test]
    fn instance_ipv6_encodes_kind_byte() {
        let prefix = test_prefix();
        let dep = make_instance(ResourceKind::Deployment);
        let svc = make_instance(ResourceKind::Service);
        let dep_addr = instance_ipv6(&prefix, &dep);
        let svc_addr = instance_ipv6(&prefix, &svc);
        // Same UUID but different kinds → different addresses
        assert_ne!(dep_addr, svc_addr);
        // Kind byte is at index 6
        assert_eq!(dep_addr.octets()[6], ResourceKind::Deployment as u8);
        assert_eq!(svc_addr.octets()[6], ResourceKind::Service as u8);
    }

    #[test]
    fn pod_network_prefix_is_64() {
        let prefix = test_prefix();
        let instance = make_instance(ResourceKind::Deployment);
        let net = pod_network_prefix(&prefix, instance.kind, 7);
        assert_eq!(net.prefix_len(), 64);
        // Interface ID portion must be zeroed
        let octets = net.network().octets();
        assert_eq!(&octets[8..], &[0u8; 8]);
    }

    // spec: INFRA#pod-networks
    // The pod /64 no longer shares its low byte with the instance address —
    // that byte is a hash of the full identity now — but it keeps the kind
    // discriminant, which is what holds pod /64s disjoint from the service
    // /128 space and the `fffe` infrastructure addresses.
    #[test]
    fn pod_prefix_keeps_the_kind_discriminant() {
        let prefix = test_prefix();
        let instance = make_instance(ResourceKind::Job);
        let net = pod_network_prefix(&prefix, instance.kind, 7);
        let addr = instance_ipv6(&prefix, &instance);
        assert_eq!(net.network().octets()[6], ResourceKind::Job as u8);
        assert_eq!(&addr.octets()[..7], &net.network().octets()[..7]);
    }

    // spec: INFRA#pod-networks
    // The slot is the prefix's own, whatever the instance's identity: static
    // Jobs once shared a nil id, and were given one prefix between them when
    // it was derived from it.
    #[test]
    fn the_slot_alone_decides_the_prefix() {
        let prefix = test_prefix();
        let a = pod_network_prefix(&prefix, ResourceKind::Job, 0);
        let b = pod_network_prefix(&prefix, ResourceKind::Job, 1);
        let c = pod_network_prefix(&prefix, ResourceKind::Deployment, 0);
        assert_ne!(a, b);
        assert_ne!(a, c, "the same slot under another kind is another prefix");
        assert_eq!(a, pod_network_prefix(&prefix, ResourceKind::Job, 0));
    }

    #[test]
    fn node_mount_addr_uses_fffe_discriminant() {
        let prefix = test_prefix(); // fd5e:ed12:3456::/48
        let addr = node_mount_addr(&prefix);
        let octets = addr.octets();
        assert_eq!(&octets[..6], &[0xfd, 0x5e, 0xed, 0x12, 0x34, 0x56]);
        assert_eq!(octets[6], 0xff);
        assert_eq!(octets[7], 0xfe);
        assert_eq!(&octets[8..15], &[0u8; 7]);
        assert_eq!(octets[15], 0x01);
    }

    #[test]
    fn node_mount_addr_same_from_node_or_pod_prefix() {
        let node: Ipv6Net = "fd5e:ed12:3456::/48".parse().unwrap();
        let pod: Ipv6Net = "fd5e:ed12:3456:0500::/64".parse().unwrap();
        assert_eq!(node_mount_addr(&node), node_mount_addr(&pod));
    }

    // spec: INFRA#metadata-endpoint-addressing
    #[test]
    fn node_metadata_addr_is_fffe_two_from_node_or_pod_prefix() {
        let node = test_prefix();
        let pod: Ipv6Net = "fd5e:ed12:3456:0500::/64".parse().unwrap();
        let expected: Ipv6Addr = "fd5e:ed12:3456:fffe::2".parse().unwrap();
        assert_eq!(node_metadata_addr(&node), expected);
        assert_eq!(node_metadata_addr(&pod), expected);
    }

    // spec: INFRA#metadata-endpoint-addressing
    // spec: INFRA#service-addresses
    // spec: INFRA#pod-networks
    // Every address the runtime allocates has a kind byte below `0xff`, or
    // lies in an infrastructure /64 whose second byte is not `0xfe`, so none
    // can be the metadata endpoint.
    #[test]
    fn node_metadata_addr_is_apart_from_every_other_address_the_runtime_allocates() {
        use crate::system::{caddy::proxy_network_prefix, resolver};

        let prefix = test_prefix();
        let metadata = node_metadata_addr(&prefix);
        assert_ne!(metadata, node_mount_addr(&prefix));
        assert_ne!(metadata, resolver::resolver_addr(&prefix));
        assert!(!resolver::resolver_network_prefix(&prefix).contains(&metadata));
        assert!(!proxy_network_prefix(&prefix).contains(&metadata));
        let kinds = [
            ResourceKind::Parameter,
            ResourceKind::Service,
            ResourceKind::Ingress,
            ResourceKind::Deployment,
            ResourceKind::Job,
            ResourceKind::Volume,
            ResourceKind::ExternalVolume,
            ResourceKind::ExternalService,
            ResourceKind::Action,
        ];
        for kind in kinds {
            assert_ne!(metadata.octets()[6], kind as u8);
            assert_ne!(metadata, instance_ipv6(&prefix, &make_instance(kind)));
            for slot in [0, 1, 0xfe, 0xff] {
                assert!(!pod_network_prefix(&prefix, kind, slot).contains(&metadata));
            }
        }
    }

    fn ing(hostname: &str, port: u16, tls: bool, http: bool) -> IngressDef {
        use crate::defs::Port;
        use crate::defs::ingress::HttpTermination;
        IngressDef {
            hostname: hostname.to_string(),
            port: Port::new(i64::from(port)).unwrap(),
            tls,
            dtls: false,
            http_terminate: http.then_some(HttpTermination::Http1),
            redirect: None,
            description: None,
            canopy_type: None,
        }
    }

    fn upstream(port: u16) -> ServiceUpstream {
        ServiceUpstream {
            routes: vec![],
            redirects: vec![],
            service_ip: "fd5e:ed12:3456:200::1".parse().unwrap(),
            service_port: port,
            proxy: crate::system::types::RouteProxy::unlimited(
                crate::defs::service::ResolvedRouteProxy::default(),
            ),
        }
    }

    // spec: PRX#redirect-routes
    // A redirect sits above the fallback rather than in place of it: a
    // service served through its routing pool keeps answering every path the
    // redirect does not claim.
    #[test]
    fn a_redirect_does_not_take_the_fallback_away_from_a_service_with_no_bindings() {
        let mut upstream = upstream(8080);
        upstream.redirects.push(HttpRedirectRoute {
            prefix: "/v1/login".to_owned(),
            target: vec![
                RedirectSegment::Literal("/api/login".to_owned()),
                RedirectSegment::Tail,
            ],
            code: 308,
            headers: RouteHeaderOps::default(),
        });

        let config =
            build_proxy_config(&[(ing("app.example.com", 443, true, true), upstream)], &[]);
        let routes = &config.virtual_hosts[0].routes;
        let prefixes: Vec<&str> = routes.iter().map(|r| r.prefix.as_str()).collect();
        assert_eq!(prefixes, vec!["/v1/login", "/"]);
        assert!(matches!(
            routes[0].handler,
            ProxyRouteHandler::RouteRedirect { code: 308, .. }
        ));
        // Emitted longest-prefix-first and terminal, so the catch-all cannot
        // shadow the redirect however the two are ordered here.
        assert!(matches!(
            routes[1].handler,
            ProxyRouteHandler::ReverseProxy { .. }
        ));
    }

    // spec: PRX#redirect-routes
    #[test]
    fn a_redirect_is_emitted_alongside_the_prefixes_a_pod_binds() {
        let mut upstream = upstream(8080);
        upstream.routes.push(HttpForwardRoute {
            prefix: "/".to_owned(),
            upstreams: vec!["[fd5e::9]:3000".to_owned()],
            proxy: crate::system::types::RouteProxy::unlimited(
                crate::defs::service::ResolvedRouteProxy::default(),
            ),
        });
        upstream.redirects.push(HttpRedirectRoute {
            prefix: "/v1/login".to_owned(),
            target: vec![RedirectSegment::Literal("/api/login".to_owned())],
            code: 308,
            headers: RouteHeaderOps::default(),
        });

        let config =
            build_proxy_config(&[(ing("app.example.com", 443, true, true), upstream)], &[]);
        let prefixes: Vec<&str> = config.virtual_hosts[0]
            .routes
            .iter()
            .map(|r| r.prefix.as_str())
            .collect();
        // One path within the hostname redirects while the hostname
        // otherwise proxies, which is the whole of what this is for.
        assert_eq!(prefixes, vec!["/v1/login", "/"]);
    }

    fn has(cfg: &ProxyConfig, port: u16, proto: ProxyListenerProto) -> bool {
        cfg.listeners
            .iter()
            .any(|l| l.port == port && l.proto == proto)
    }

    // spec: PRX#plaintext-ingresses
    #[test]
    fn plaintext_http_ingress_listens_for_http() {
        // The shape a site-ingress attachment produces when its parent's TLS
        // provisioning mode is `none`: terminates HTTP, terminates no TLS.
        let cfg = build_proxy_config(&[(ing("clinic.local", 80, false, true), upstream(80))], &[]);

        assert!(
            has(&cfg, 80, ProxyListenerProto::Http),
            "plaintext HTTP ingress must listen for HTTP, got {:?}",
            cfg.listeners
        );
        assert!(
            !has(&cfg, 80, ProxyListenerProto::Https),
            "plaintext HTTP ingress must not listen for HTTPS"
        );
    }

    // spec: PRX#plaintext-ingresses
    #[test]
    fn plaintext_http_ingress_takes_no_quic_listener() {
        let cfg = build_proxy_config(&[(ing("clinic.local", 80, false, true), upstream(80))], &[]);
        assert!(
            !has(&cfg, 80, ProxyListenerProto::Quic),
            "HTTP/3 is TLS-only, so a plaintext ingress must take no QUIC listener"
        );
    }

    // spec: PRX#plaintext-ingresses
    #[test]
    fn tls_http_ingress_still_listens_for_https_and_quic() {
        let cfg = build_proxy_config(
            &[(ing("clinic.example.com", 443, true, true), upstream(80))],
            &[],
        );
        assert!(has(&cfg, 443, ProxyListenerProto::Https));
        assert!(has(&cfg, 443, ProxyListenerProto::Quic));
        assert!(!has(&cfg, 443, ProxyListenerProto::Http));
    }

    // spec: PRX#plaintext-ingresses
    #[test]
    fn tls_passthrough_ingress_takes_no_quic_listener() {
        // `Terminate.Tls + Output.Tcp`: terminates TLS but not HTTP, so it
        // serves no HTTP/3 and must be unaffected by the plaintext handling.
        let cfg = build_proxy_config(
            &[(ing("db.example.com", 5432, true, false), upstream(5432))],
            &[],
        );
        assert!(!has(&cfg, 5432, ProxyListenerProto::Quic));
    }

    // spec: PRX#port-scope
    #[test]
    fn one_hostname_on_two_ports_yields_one_vhost_per_port() {
        // A public site on :80 and an admin endpoint on :8080 under one
        // hostname. Keyed by name and termination alone they merged, and the
        // first answered on both ports.
        let cfg = build_proxy_config(
            &[
                (ing("x.example.com", 80, false, true), upstream(3000)),
                (ing("x.example.com", 8080, false, true), upstream(4000)),
            ],
            &[],
        );

        let mut ports: Vec<u16> = cfg.virtual_hosts.iter().map(|v| v.port).collect();
        ports.sort_unstable();
        assert_eq!(ports, vec![80, 8080], "got {:?}", cfg.virtual_hosts);
        for vhost in &cfg.virtual_hosts {
            assert_eq!(vhost.routes.len(), 1, "each keeps only its own route");
        }
    }

    // spec: PRX#plaintext-ingresses
    #[test]
    fn plaintext_and_tls_ingresses_on_one_hostname_stay_separate() {
        // One hostname, plaintext on :80 and TLS-terminating on :443. Keying
        // vhosts by hostname alone would merge these and serve the plaintext
        // routes from the HTTPS server.
        let cfg = build_proxy_config(
            &[
                (ing("clinic.local", 80, false, true), upstream(80)),
                (ing("clinic.local", 443, true, true), upstream(80)),
            ],
            &[],
        );

        assert_eq!(cfg.virtual_hosts.len(), 2, "got {:?}", cfg.virtual_hosts);
        let plain = cfg.virtual_hosts.iter().filter(|v| !v.tls_acme).count();
        let secure = cfg.virtual_hosts.iter().filter(|v| v.tls_acme).count();
        assert_eq!((plain, secure), (1, 1));
        assert!(
            cfg.virtual_hosts
                .iter()
                .all(|v| v.hostname == "clinic.local"),
            "both vhosts describe the same hostname"
        );
        assert!(has(&cfg, 80, ProxyListenerProto::Http));
        assert!(has(&cfg, 443, ProxyListenerProto::Https));
    }
}
