use std::collections::BTreeSet;

use ipnet::Ipv6Net;
use seedling_protocol::names::{AppName, AppServiceName, SiteIngressName};

use super::{
    AppSnapshot,
    services::{AppService, ServicesByApp},
};
use crate::{
    defs::{
        Port,
        ingress::{Claim, ClaimTransport, HttpTermination, IngressDef},
        resource::ResourceKind,
    },
    runtime::{
        AppPhase, InstanceRegistry,
        site_ingress_attachments::{
            self, AttachmentProtocol, AttachmentTarget, SiteIngressAttachment,
        },
        site_ingresses::{self, SiteIngressDef, TlsProvider},
    },
    system::{
        translate::proxy::{RedirectTarget, ServiceUpstream},
        types::{DtlsRoute, HttpServiceRef, L4Proto, L4Route},
    },
};

/// Result of resolving every site-ingress attachment against the current
/// app set + registry. Entries that couldn't be resolved (e.g. their target
/// app/service doesn't exist) appear in `missing_targets`; the reconciler
/// files faults from that set so operators see a clear error.
#[derive(Default)]
pub(super) struct SiteProxyData {
    pub forwards: Vec<(SiteIngressName, IngressDef, ServiceUpstream)>,
    pub redirects: Vec<(SiteIngressName, IngressDef, RedirectTarget)>,
    /// L4 (tcp/udp) forward attachments, resolved to a Caddy L4 route.
    /// Listener port comes from the attachment; upstream is the same
    /// IPv6 service address the HTTP path uses.
    // spec: SITE#attachments
    pub l4_routes: Vec<SiteL4Entry>,
    /// `(site_ingress, port, protocol, reason)` for entries that couldn't
    /// be resolved this tick. Used for fault filing.
    pub unresolved: Vec<UnresolvedAttachment>,
    /// When each attachment, by its site ingress, port and protocol, was
    /// created, which orders attachments making conflicting claims.
    // spec: SITE#ingress-conflicts
    pub created: std::collections::BTreeMap<(SiteIngressName, u16, AttachmentProtocol), String>,
}

#[derive(Debug, Clone)]
pub(super) struct UnresolvedAttachment {
    pub site_ingress: String,
    pub port: u16,
    pub protocol: AttachmentProtocol,
    pub reason: String,
}

/// One resolved L4 (tcp/udp) site-ingress attachment. We carry the parent
/// site ingress's name alongside the route so the conflict detector can
/// attribute collisions and the reconciler can drop both sides from the proxy
/// config when an app ingress makes a conflicting claim.
// spec: SITE#attachments
#[derive(Debug, Clone)]
pub(super) struct SiteL4Entry {
    pub site_ingress: SiteIngressName,
    pub route: L4Route,
}

/// Snapshot of the site ingress / attachment tables, loaded once per
/// reconcile tick. The collect step is a pure function over this snapshot
/// so it can run alongside the other phase computations without holding
/// the DB lock.
#[cfg_attr(test, derive(Default))]
pub(super) struct SiteIngressSnapshot {
    pub ingresses: Vec<SiteIngressDef>,
    pub attachments: Vec<SiteIngressAttachment>,
}

/// Read the site ingresses and their attachments for one tick.
///
/// A failed read is an error, never an empty snapshot: the snapshot feeds the
/// proxy configuration and the redirect rules, which are applied wholesale, so
/// an empty one would withdraw every site ingress port.
// spec: SITE#site-ingresses, SITE#attachments
// spec: SITE#unreadable-site-ingresses
pub(super) fn load(db: &crate::runtime::db::Db) -> rusqlite::Result<SiteIngressSnapshot> {
    Ok(SiteIngressSnapshot {
        ingresses: site_ingresses::list(db)?,
        attachments: site_ingress_attachments::list_all(db)?,
    })
}

// spec: SITE#site-ingresses, SITE#attachments
pub(super) fn collect(
    snapshot: &SiteIngressSnapshot,
    apps: &[AppSnapshot],
    services_by_app: &ServicesByApp,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
) -> SiteProxyData {
    let mut data = SiteProxyData {
        forwards: Vec::new(),
        redirects: Vec::new(),
        l4_routes: Vec::new(),
        unresolved: Vec::new(),
        created: std::collections::BTreeMap::new(),
    };

    for ingress in &snapshot.ingresses {
        // spec: SITE#sources discovered ingresses that have lost
        // their source (e.g. tailscaled is offline) skip serving but stay in
        // the DB so attachments survive the outage.
        if ingress.stale {
            continue;
        }
        for att in snapshot
            .attachments
            .iter()
            .filter(|a| a.site_ingress == ingress.name)
        {
            data.created.insert(
                (ingress.name.clone(), att.port, att.protocol),
                att.created_at.clone(),
            );
            resolve_attachment(
                ingress,
                att,
                apps,
                services_by_app,
                node_prefix,
                registry,
                &mut data,
            );
        }
    }

    data
}

fn resolve_attachment(
    ingress: &SiteIngressDef,
    att: &SiteIngressAttachment,
    apps: &[AppSnapshot],
    services_by_app: &ServicesByApp,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    data: &mut SiteProxyData,
) {
    // L4 (TCP/UDP) attachments take a separate path through Caddy's L4
    // module; redirect targets only make sense on HTTP, so a TCP/UDP
    // redirect is a configuration error.
    if matches!(
        att.protocol,
        AttachmentProtocol::Tcp | AttachmentProtocol::Udp
    ) {
        // spec: SITE#attachments
        match &att.target {
            AttachmentTarget::Forward { app, service } => {
                match resolve_forward_stream(
                    app,
                    service,
                    att.protocol,
                    apps,
                    services_by_app,
                    node_prefix,
                    registry,
                ) {
                    Ok((upstreams, http_service)) => {
                        let proto = match att.protocol {
                            AttachmentProtocol::Tcp => L4Proto::Tcp,
                            AttachmentProtocol::Udp => L4Proto::Udp,
                            AttachmentProtocol::Http => {
                                unreachable!("guarded by outer match")
                            }
                        };
                        data.l4_routes.push(SiteL4Entry {
                            site_ingress: ingress.name.clone(),
                            route: L4Route {
                                port: att.port,
                                proto,
                                upstreams,
                                http_service,
                                terminate_tls: false,
                                hostname: None,
                            },
                        });
                    }
                    Err(reason) => data.unresolved.push(UnresolvedAttachment {
                        site_ingress: ingress.name.as_str().to_owned(),
                        port: att.port,
                        protocol: att.protocol,
                        reason,
                    }),
                }
            }
            AttachmentTarget::Redirect { .. } => {
                data.unresolved.push(UnresolvedAttachment {
                    site_ingress: ingress.name.as_str().to_owned(),
                    port: att.port,
                    protocol: att.protocol,
                    reason: format!(
                        "redirect targets are only valid on HTTP attachments, not {}",
                        att.protocol
                    ),
                });
            }
        }
        return;
    }

    let term = match att.protocol {
        AttachmentProtocol::Http => HttpTermination::Http1,
        AttachmentProtocol::Tcp | AttachmentProtocol::Udp => unreachable!("handled above"),
    };

    let port = match Port::new(i64::from(att.port)) {
        Ok(p) => p,
        Err(e) => {
            data.unresolved.push(UnresolvedAttachment {
                site_ingress: ingress.name.as_str().to_owned(),
                port: att.port,
                protocol: att.protocol,
                reason: format!("port {} rejected: {}", att.port, e),
            });
            return;
        }
    };

    // TLS termination is determined by the parent site ingress's TLS
    // provider. `none` means plaintext (no TLS termination); anything
    // else means Caddy terminates TLS on this listener.
    let tls = !matches!(ingress.tls_provider, TlsProvider::None);
    let def = IngressDef {
        hostname: ingress.hostname.clone(),
        port,
        tls,
        dtls: false,
        http_terminate: Some(term),
        // Site ingresses don't currently support an in-vhost HTTP→HTTPS
        // redirect; redirect attachments are independent entries on
        // their own (port, protocol).
        redirect: None,
        description: None,
        canopy_type: None,
    };

    match &att.target {
        AttachmentTarget::Forward { app, service } => {
            match resolve_forward_routes(app, service, apps, services_by_app) {
                Ok(upstream) => data.forwards.push((ingress.name.clone(), def, upstream)),
                Err(reason) => data.unresolved.push(UnresolvedAttachment {
                    site_ingress: ingress.name.as_str().to_owned(),
                    port: att.port,
                    protocol: att.protocol,
                    reason,
                }),
            }
        }
        AttachmentTarget::Redirect {
            url,
            code,
            preserve_path,
        } => {
            data.redirects.push((
                ingress.name.clone(),
                def,
                RedirectTarget {
                    url: url.clone(),
                    code: *code,
                    preserve_path: *preserve_path,
                },
            ));
        }
    }
}

/// The service a forward attachment names, where a pod of its app binds it or
/// it answers for itself.
// spec: SITE#attachments
fn target_service<'a>(
    target_app: &AppName,
    target_service: &AppServiceName,
    apps: &[AppSnapshot],
    services_by_app: &'a ServicesByApp,
) -> Result<&'a AppService, String> {
    if !apps
        .iter()
        .any(|a| &a.name == target_app && a.phase != AppPhase::NotInstalled)
    {
        return Err(format!("target app {target_app:?} is not installed"));
    }
    let service = services_by_app
        .get(target_app)
        .and_then(|services| services.named(target_service.as_str()))
        .ok_or_else(|| {
            format!(
                "target app {target_app:?} does not declare service {:?}",
                target_service.as_str()
            )
        })?;
    if service.pools.is_empty() && !service.redirects() {
        return Err(format!(
            "no pod binds {target_app}/{} and it declares no redirect route",
            target_service.as_str()
        ));
    }
    Ok(service)
}

/// The routes an `http` attachment's requests are answered by, which are the
/// target service's own.
// spec: SITE#attachments
// spec: PRX#route-emission
fn resolve_forward_routes(
    app: &AppName,
    service: &AppServiceName,
    apps: &[AppSnapshot],
    services_by_app: &ServicesByApp,
) -> Result<ServiceUpstream, String> {
    let target = target_service(app, service, apps, services_by_app)?;
    if !target.service.is_http() {
        return Err(format!(
            "{app}/{} is not an HTTP service, so an http attachment cannot forward to it",
            service.as_str()
        ));
    }
    Ok(super::proxy::service_upstream(app, target))
}

/// Where a `tcp` or `udp` attachment's traffic is delivered: the target
/// service's address, or the service itself where it is an HTTP service.
// spec: SITE#attachments
fn resolve_forward_stream(
    app: &AppName,
    service: &AppServiceName,
    protocol: AttachmentProtocol,
    apps: &[AppSnapshot],
    services_by_app: &ServicesByApp,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
) -> Result<(Vec<String>, Option<HttpServiceRef>), String> {
    let target = target_service(app, service, apps, services_by_app)?;
    let name = service.as_str();
    if target.service.is_http() {
        if protocol == AttachmentProtocol::Udp {
            return Err(format!(
                "{app}/{name} is an HTTP service, so a udp attachment cannot forward to it"
            ));
        }
        // spec: PRX#http-service-serving
        let service = super::proxy::http_service_ref(app, &target.service);
        return Ok((Vec::new(), Some(service)));
    }
    let instance = registry
        .get_or_create_singleton(app, ResourceKind::Service, Some(name))
        .map_err(|e| format!("registry lookup for {app}/{name} failed: {e}"))?;
    let address = registry
        .service_address(node_prefix, &instance)
        .map_err(|e| format!("address lookup for {app}/{name} failed: {e}"))?;
    let upstream = format!("[{address}]:{}", target.service.port.get());
    Ok((vec![upstream], None))
}

/// What the proxy serves for one app ingress.
pub(super) enum AppServe {
    /// An HTTP-terminating ingress, routed through a virtual host.
    Http(Box<ServiceUpstream>),
    /// An ingress that passes TCP through or terminates TLS without HTTP.
    Tcp(L4Route),
    /// An ingress that terminates DTLS.
    Dtls(DtlsRoute),
}

/// An app ingress, carrying its app so it can take part in conflict
/// resolution whatever it is served as, and the instance it is recorded
/// against so that only one this tick serves is recorded ready.
// spec: ING#claims-across-apps
// spec: OBS#recording
pub(super) struct AppIngress {
    pub app: AppName,
    pub def: IngressDef,
    pub serve: AppServe,
    pub instance: crate::runtime::identity::ResourceInstance,
}

impl AppIngress {
    fn name(&self) -> String {
        ingress_resource_name(&self.def)
    }
}

/// An ingress's name inside its app's resource map: `<hostname>:<port>`.
/// Mirrors `crate::defs::ingress::ingress_resource_name` without depending on
/// the definitions side of the codebase here.
fn ingress_resource_name(def: &IngressDef) -> String {
    format!("{}:{}", def.hostname, def.port.get())
}

/// One party's claims, in the order the party ranks among those competing for
/// a port.
struct Candidate {
    claims: Vec<Claim>,
    /// The candidate this one is served with. Where that one is left out this
    /// one is too, and takes no claim away from anything else.
    rides_with: Option<usize>,
}

enum Admission {
    Served,
    /// Left out because `theirs`, a claim of the served candidate `by`,
    /// conflicts with `mine`.
    Lost {
        mine: Claim,
        theirs: Claim,
        by: usize,
    },
    /// Left out with the candidate it rides with.
    WithParent,
}

/// Serve candidates in order, leaving out each one that makes a claim
/// conflicting with one of a candidate already served.
///
/// Two candidates of one owner are held to this as any others are: two of one
/// app's ingresses cannot conflict, since such a definition fails to evaluate,
/// but two attachments of one site ingress can, and serving both would bind
/// one address twice.
///
/// A conflict is between pairs of claims, so which candidates are served can
/// depend on the order. Callers rank candidates so the outcome is the same on
/// every tick.
// spec: PRX#shared-ports
fn admit(candidates: &[Candidate]) -> Vec<Admission> {
    let mut outcome: Vec<Admission> = Vec::with_capacity(candidates.len());
    for (idx, candidate) in candidates.iter().enumerate() {
        if let Some(parent) = candidate.rides_with
            && !matches!(outcome[parent], Admission::Served)
        {
            outcome.push(Admission::WithParent);
            continue;
        }
        let blocked = candidates[..idx]
            .iter()
            .zip(&outcome)
            .enumerate()
            .filter(|(_, (_, admission))| matches!(admission, Admission::Served))
            .find_map(|(by, (served, _))| {
                candidate.claims.iter().find_map(|mine| {
                    served
                        .claims
                        .iter()
                        .find(|theirs| mine.conflicts_with(theirs))
                        .map(|theirs| Admission::Lost {
                            mine: mine.clone(),
                            theirs: theirs.clone(),
                            by,
                        })
                })
            });
        outcome.push(blocked.unwrap_or(Admission::Served));
    }
    outcome
}

/// A claim of an app ingress that was left out of the proxy because another
/// app's ingress, whose app installed first, makes a conflicting claim.
// spec: ING#claims-across-apps
#[derive(Debug, Clone)]
pub(super) struct LostAppClaim {
    pub app: AppName,
    pub ingress: String,
    /// The claim is the ingress's HTTP redirect, which alone is left out, and
    /// not the ingress.
    pub redirect: bool,
    pub claim: Claim,
    /// The ingress whose claim is served, and that claim.
    pub served: ServedClaim,
}

#[derive(Debug, Clone)]
pub(super) struct ServedClaim {
    pub app: AppName,
    pub ingress: String,
    pub claim: Claim,
}

/// Keep, of the app ingresses making conflicting claims, those of the app whose
/// install completed first, and report the rest.
///
/// `install_seq` gives each app's place in the order installs completed; an
/// app with none ranks after every app with one, and the app name breaks a
/// tie, so the outcome is the same on every tick.
///
/// An ingress is left out whole, whichever of its claims lost. Its redirect is
/// a claim of its own: where only that loses, only the redirect is left out.
// spec: ING#claims-across-apps
pub(super) fn resolve_app_claims(
    mut ingresses: Vec<AppIngress>,
    install_seq: impl Fn(&AppName) -> Option<i64>,
) -> (Vec<AppIngress>, Vec<LostAppClaim>) {
    ingresses.sort_by_cached_key(|i| {
        (
            install_seq(&i.app).unwrap_or(i64::MAX),
            i.app.clone(),
            i.name(),
        )
    });

    // (index into `ingresses`, whether the candidate is its redirect)
    let mut slots: Vec<(usize, bool)> = Vec::new();
    let mut candidates: Vec<Candidate> = Vec::new();
    for (idx, ingress) in ingresses.iter().enumerate() {
        let core = candidates.len();
        slots.push((idx, false));
        candidates.push(Candidate {
            claims: ingress.def.claims(),
            rides_with: None,
        });
        if let Some(redirect) = ingress.def.redirect_claim() {
            slots.push((idx, true));
            candidates.push(Candidate {
                claims: vec![redirect],
                rides_with: Some(core),
            });
        }
    }
    let outcome = admit(&candidates);

    let mut lost = Vec::new();
    let mut dropped: BTreeSet<usize> = BTreeSet::new();
    let mut redirects_dropped: BTreeSet<usize> = BTreeSet::new();
    for ((idx, redirect), admission) in slots.iter().zip(&outcome) {
        let Admission::Lost { mine, theirs, by } = admission else {
            continue;
        };
        let ingress = &ingresses[*idx];
        let (served_idx, _) = slots[*by];
        let served = &ingresses[served_idx];
        lost.push(LostAppClaim {
            app: ingress.app.clone(),
            ingress: ingress.name(),
            redirect: *redirect,
            claim: mine.clone(),
            served: ServedClaim {
                app: served.app.clone(),
                ingress: served.name(),
                claim: theirs.clone(),
            },
        });
        if *redirect {
            redirects_dropped.insert(*idx);
        } else {
            dropped.insert(*idx);
        }
    }

    let kept = ingresses
        .into_iter()
        .enumerate()
        .filter(|(idx, _)| !dropped.contains(idx))
        .map(|(idx, mut ingress)| {
            if redirects_dropped.contains(&idx) {
                ingress.def.redirect = None;
            }
            ingress
        })
        .collect();
    (kept, lost)
}

/// A site ingress attachment left out of the proxy because an attachment of
/// another site ingress, created first, makes a conflicting claim.
// spec: SITE#ingress-conflicts
#[derive(Debug, Clone)]
pub(super) struct LostSiteClaim {
    pub site_ingress: SiteIngressName,
    pub claim: Claim,
    /// The site ingress whose attachment is served, and its claim.
    pub served: SiteIngressName,
    pub served_claim: Claim,
}

/// Where a resolved site attachment is held in a [`SiteProxyData`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SiteEntry {
    Forward(usize),
    Redirect(usize),
    L4(usize),
}

/// One attachment as a party to conflict resolution.
struct SiteClaimant {
    entry: SiteEntry,
    site_ingress: SiteIngressName,
    port: u16,
    protocol: AttachmentProtocol,
    claims: Vec<Claim>,
}

impl SiteProxyData {
    /// Every attachment held: where it is held, its site ingress, port and
    /// protocol, and what it claims.
    fn entries(&self) -> Vec<SiteClaimant> {
        let mut out = Vec::new();
        for (i, (name, def, _)) in self.forwards.iter().enumerate() {
            out.push(SiteClaimant {
                entry: SiteEntry::Forward(i),
                site_ingress: name.clone(),
                port: def.port.get(),
                protocol: AttachmentProtocol::Http,
                claims: def.claims(),
            });
        }
        for (i, (name, def, _)) in self.redirects.iter().enumerate() {
            out.push(SiteClaimant {
                entry: SiteEntry::Redirect(i),
                site_ingress: name.clone(),
                port: def.port.get(),
                protocol: AttachmentProtocol::Http,
                claims: def.claims(),
            });
        }
        for (i, entry) in self.l4_routes.iter().enumerate() {
            let (transport, protocol) = match entry.route.proto {
                L4Proto::Tcp => (ClaimTransport::Tcp, AttachmentProtocol::Tcp),
                L4Proto::Udp => (ClaimTransport::Udp, AttachmentProtocol::Udp),
            };
            out.push(SiteClaimant {
                entry: SiteEntry::L4(i),
                site_ingress: entry.site_ingress.clone(),
                port: entry.route.port,
                protocol,
                claims: vec![Claim::whole_port(entry.route.port, transport)],
            });
        }
        out
    }

    /// When the attachment was created, or the empty string, which ranks
    /// first, for one the snapshot did not record.
    fn created_at(&self, claimant: &SiteClaimant) -> String {
        self.created
            .get(&(
                claimant.site_ingress.clone(),
                claimant.port,
                claimant.protocol,
            ))
            .cloned()
            .unwrap_or_default()
    }

    fn retain_entries(&mut self, keep: impl Fn(SiteEntry) -> bool) {
        let mut index = 0;
        self.forwards.retain(|_| {
            let k = keep(SiteEntry::Forward(index));
            index += 1;
            k
        });
        let mut index = 0;
        self.redirects.retain(|_| {
            let k = keep(SiteEntry::Redirect(index));
            index += 1;
            k
        });
        let mut index = 0;
        self.l4_routes.retain(|_| {
            let k = keep(SiteEntry::L4(index));
            index += 1;
            k
        });
    }
}

/// Keep, of the attachments making conflicting claims, those created first,
/// whether of one site ingress or of two, and report the rest.
///
/// The site ingress, then where the attachment is held, breaks a tie, so the
/// outcome is the same on every tick.
// spec: SITE#ingress-conflicts
pub(super) fn resolve_site_claims(mut data: SiteProxyData) -> (SiteProxyData, Vec<LostSiteClaim>) {
    let mut claimants = data.entries();
    claimants.sort_by_cached_key(|c| (data.created_at(c), c.site_ingress.clone(), c.entry));
    let candidates: Vec<Candidate> = claimants
        .iter()
        .map(|c| Candidate {
            claims: c.claims.clone(),
            rides_with: None,
        })
        .collect();
    let outcome = admit(&candidates);

    let mut lost = Vec::new();
    let mut dropped: BTreeSet<SiteEntry> = BTreeSet::new();
    for (claimant, admission) in claimants.iter().zip(&outcome) {
        let Admission::Lost { mine, theirs, by } = admission else {
            continue;
        };
        dropped.insert(claimant.entry);
        lost.push(LostSiteClaim {
            site_ingress: claimant.site_ingress.clone(),
            claim: mine.clone(),
            served: claimants[*by].site_ingress.clone(),
            served_claim: theirs.clone(),
        });
    }
    data.retain_entries(|entry| !dropped.contains(&entry));
    (data, lost)
}

/// One side of an app's claim against a site ingress attachment's, which is
/// why both are left out of the proxy.
#[derive(Debug, Clone)]
pub(super) struct ConflictParty {
    pub app: AppName,
    pub ingress: String,
    /// The app's claim is its ingress's HTTP redirect, not the ingress itself.
    pub redirect: bool,
    pub app_claim: Claim,
    pub site_ingress: SiteIngressName,
    pub site_claim: Claim,
}

/// App ingresses and site ingress attachments making conflicting claims, and
/// what the proxy is to leave out because of them. The reconciler files faults
/// for each party and clears them on the first tick where the conflict no
/// longer appears.
// spec: SITE#ingress-conflicts
#[derive(Debug, Default, Clone)]
pub(super) struct ConflictReport {
    /// App claims against site attachment claims.
    pub parties: Vec<ConflictParty>,
    /// App ingresses left out because another app's ingress makes a
    /// conflicting claim.
    // spec: ING#claims-across-apps
    pub app_claims: Vec<LostAppClaim>,
    /// Site ingress attachments left out because an attachment of another site
    /// ingress, created first, makes a conflicting claim.
    // spec: SITE#ingress-conflicts
    pub site_claims: Vec<LostSiteClaim>,
    /// App ingresses left out whole because of a site attachment.
    dropped_ingresses: BTreeSet<(AppName, String)>,
    /// App ingresses whose redirect alone is left out because of a site
    /// attachment; the ingress itself is served.
    // spec: PRX#shared-ports
    dropped_redirects: BTreeSet<(AppName, String)>,
    dropped_site: BTreeSet<SiteEntry>,
}

/// Find every app claim and site attachment claim that conflict. Caller is
/// responsible for passing the result to [`drop_conflicting`], which removes
/// both sides before the proxy configuration is built.
// spec: SITE#ingress-conflicts
pub(super) fn detect_conflicts(apps: &[AppIngress], site: &SiteProxyData) -> ConflictReport {
    let site_claimants = site.entries();
    let mut report = ConflictReport::default();

    let mut find = |app: &AppIngress, redirect: bool, claim: &Claim| {
        let mut found = false;
        for claimant in &site_claimants {
            for site_claim in claimant.claims.iter().filter(|c| claim.conflicts_with(c)) {
                found = true;
                report.dropped_site.insert(claimant.entry);
                report.parties.push(ConflictParty {
                    app: app.app.clone(),
                    ingress: app.name(),
                    redirect,
                    app_claim: claim.clone(),
                    site_ingress: claimant.site_ingress.clone(),
                    site_claim: site_claim.clone(),
                });
            }
        }
        found
    };

    for app in apps {
        let mut whole = false;
        for claim in app.def.claims() {
            whole |= find(app, false, &claim);
        }
        if whole {
            report
                .dropped_ingresses
                .insert((app.app.clone(), app.name()));
        } else if let Some(claim) = app.def.redirect_claim()
            && find(app, true, &claim)
        {
            report
                .dropped_redirects
                .insert((app.app.clone(), app.name()));
        }
    }
    report
}

/// Leave out of the app ingresses and the site data what `report` says to:
/// both sides of each conflict between them. An ingress whose redirect alone
/// conflicts keeps being served without it.
// spec: SITE#ingress-conflicts
// spec: PRX#shared-ports
/// The ports the proxy binds for the ingresses served: what each app ingress
/// and its HTTP redirect claim, and what each site ingress attachment claims.
// spec: PRX#shared-ports
pub(super) fn claimed_ports(apps: &[AppIngress], site: &SiteProxyData) -> BTreeSet<u16> {
    apps.iter()
        .flat_map(|ingress| {
            ingress
                .def
                .claims()
                .into_iter()
                .chain(ingress.def.redirect_claim())
        })
        .chain(site.entries().into_iter().flat_map(|entry| entry.claims))
        .map(|claim| claim.port)
        .collect()
}

/// Leave out every ingress claiming a port in `held`, as [`drop_conflicting`]
/// leaves out one whose claim was lost, and leave out an HTTP redirect alone
/// where only the port it answers on is held.
// spec: PRX#http-service-serving
pub(super) fn hold_back(
    apps: Vec<AppIngress>,
    mut site: SiteProxyData,
    held: &BTreeSet<u16>,
) -> (Vec<AppIngress>, SiteProxyData) {
    if held.is_empty() {
        return (apps, site);
    }
    let apps = apps
        .into_iter()
        .filter(|i| !held.contains(&i.def.port.get()))
        .map(|mut i| {
            i.def.redirect.take_if(|r| held.contains(&r.port.get()));
            i
        })
        .collect();
    let dropped: BTreeSet<SiteEntry> = site
        .entries()
        .into_iter()
        .filter(|claimant| claimant.claims.iter().any(|c| held.contains(&c.port)))
        .map(|claimant| claimant.entry)
        .collect();
    site.retain_entries(|entry| !dropped.contains(&entry));
    (apps, site)
}

pub(super) fn drop_conflicting(
    apps: Vec<AppIngress>,
    mut site: SiteProxyData,
    report: &ConflictReport,
) -> (Vec<AppIngress>, SiteProxyData) {
    let apps = apps
        .into_iter()
        .filter(|i| {
            !report
                .dropped_ingresses
                .contains(&(i.app.clone(), i.name()))
        })
        .map(|mut i| {
            if report
                .dropped_redirects
                .contains(&(i.app.clone(), i.name()))
            {
                i.def.redirect = None;
            }
            i
        })
        .collect();
    site.retain_entries(|entry| !report.dropped_site.contains(&entry));
    (apps, site)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::ingress::{HttpTermination, IngressDef};

    fn def(hostname: &str, port: u16) -> IngressDef {
        IngressDef {
            hostname: hostname.to_owned(),
            port: Port::new(i64::from(port)).unwrap(),
            tls: true,
            dtls: false,
            http_terminate: Some(HttpTermination::Http1),
            redirect: None,
            description: None,
            canopy_type: None,
        }
    }

    fn redirect_target() -> RedirectTarget {
        RedirectTarget {
            url: "https://new.example.com".to_owned(),
            code: 307,
            preserve_path: true,
        }
    }

    fn site(name: &str) -> SiteIngressName {
        SiteIngressName::new(name).unwrap()
    }

    fn snapshot(script: &str) -> AppSnapshot {
        let name = AppName::new("demo").unwrap();
        let (app, err) = crate::runtime::apps::evaluate_script(
            &name,
            script,
            &std::collections::BTreeMap::new(),
            &crate::ScriptLimits::default(),
        );
        assert!(err.is_none(), "test script must evaluate: {err:?}");
        AppSnapshot {
            name,
            desired: Default::default(),
            steady: true,
            app_def: app.def.load_full(),
            declarations: app.def.load_full(),
            phase: crate::runtime::AppPhase::Installed,
            phase_handle: std::sync::Arc::new(parking_lot::Mutex::new(
                crate::runtime::AppPhase::Installed,
            )),
            warm_cert_hostnames: Default::default(),
            app_priority: Default::default(),
            gate_keys: Default::default(),
            gates: Default::default(),
            install_seq: Some(1),
            tmpfs_targets: Vec::new(),
        }
    }

    // spec: SITE#attachments
    #[test]
    fn an_attachment_is_resolved_by_what_its_service_carries() {
        let app = snapshot(
            r#"
            let dns = app.service("dns", 53);
            let web = app.service("web", 80).http();
            app.deployment("app").image("docker.io/library/nginx:1")
                .udp(5300, dns)
                .http(8080, web.route("/"));
            app.service("moved").http().route("/old").redirect("/new");
            app.service("unbound");
        "#,
        );
        let resolve = |service: &str, port, protocol| {
            let data = collect(
                &SiteIngressSnapshot {
                    ingresses: vec![SiteIngressDef {
                        name: site("edge"),
                        hostname: "edge.example.com".to_owned(),
                        description: None,
                        source: site_ingresses::SiteIngressSource::Manual,
                        tls_provider: TlsProvider::None,
                        stale: false,
                        created_at: String::new(),
                    }],
                    attachments: vec![SiteIngressAttachment {
                        site_ingress: site("edge"),
                        port,
                        protocol,
                        target: AttachmentTarget::Forward {
                            app: app.name.clone(),
                            service: AppServiceName::new(service).unwrap(),
                        },
                        created_at: String::new(),
                    }],
                },
                std::slice::from_ref(&app),
                &crate::system::reconcile::services::AppServices::of_apps(
                    std::slice::from_ref(&app),
                    &Default::default(),
                ),
                &"fd5e:ed12:3456::/48".parse().unwrap(),
                &crate::runtime::EphemeralInstanceRegistry::new(),
            );
            match (data.unresolved.as_slice(), data.l4_routes.as_slice()) {
                ([refused], []) => Err(refused.reason.clone()),
                ([], [l4]) => Ok(match &l4.route.http_service {
                    Some(service) => format!("the listener of {service}"),
                    None => l4.route.upstreams.join(","),
                }),
                ([], []) => Ok(format!("{} routes", data.forwards[0].2.routes.len())),
                _ => panic!("one attachment is served or refused, not both"),
            }
        };

        // Whatever the attachment's own port, the traffic reaches the
        // service's.
        for protocol in [AttachmentProtocol::Tcp, AttachmentProtocol::Udp] {
            assert!(resolve("dns", 5999, protocol).unwrap().ends_with("]:53"));
        }
        assert!(
            resolve("dns", 443, AttachmentProtocol::Http)
                .unwrap_err()
                .contains("not an HTTP service")
        );

        assert_eq!(
            resolve("web", 443, AttachmentProtocol::Http).unwrap(),
            "1 routes"
        );
        assert_eq!(
            resolve("web", 8443, AttachmentProtocol::Tcp).unwrap(),
            "the listener of demo/web"
        );
        assert!(
            resolve("web", 443, AttachmentProtocol::Udp)
                .unwrap_err()
                .contains("is an HTTP service")
        );

        assert!(
            resolve("moved", 443, AttachmentProtocol::Http).is_ok(),
            "a redirect answers for itself"
        );
        assert!(resolve("unbound", 443, AttachmentProtocol::Tcp).is_err());
        assert!(resolve("absent", 443, AttachmentProtocol::Tcp).is_err());
    }

    fn app_ingress(app: &AppName, def: IngressDef) -> AppIngress {
        let serve = if def.dtls {
            AppServe::Dtls(DtlsRoute {
                port: def.port.get(),
                hostname: def.hostname.clone(),
                upstream: "[fd5e::1]:5684".to_owned(),
                ingress: ingress_resource_name(&def),
            })
        } else if def.http_terminate.is_none() {
            AppServe::Tcp(L4Route {
                port: def.port.get(),
                proto: L4Proto::Tcp,
                upstreams: vec!["[fd5e::1]:5432".to_owned()],
                http_service: None,
                terminate_tls: def.tls,
                hostname: def.tls.then(|| def.hostname.clone()),
            })
        } else {
            AppServe::Http(Box::default())
        };
        AppIngress {
            app: app.clone(),
            instance: crate::runtime::identity::ResourceInstance::new_singleton(
                app.clone(),
                ResourceKind::Ingress,
                ingress_resource_name(&def),
            ),
            def,
            serve,
        }
    }

    fn tls_def(hostname: &str, port: u16) -> IngressDef {
        IngressDef {
            http_terminate: None,
            ..def(hostname, port)
        }
    }

    fn dtls_def(hostname: &str, port: u16) -> IngressDef {
        IngressDef {
            tls: false,
            dtls: true,
            http_terminate: None,
            ..def(hostname, port)
        }
    }

    fn pass_through_def(hostname: &str, port: u16) -> IngressDef {
        IngressDef {
            tls: false,
            http_terminate: None,
            ..def(hostname, port)
        }
    }

    fn plaintext(hostname: &str, port: u16) -> IngressDef {
        IngressDef {
            tls: false,
            ..def(hostname, port)
        }
    }

    // spec: SITE#ingress-conflicts
    #[test]
    fn an_app_ingress_conflicts_with_a_redirect_attachment_on_its_hostname_and_port() {
        let app = AppName::new("web").unwrap();
        let apps = vec![app_ingress(&app, def("shared.example.com", 443))];
        let data = SiteProxyData {
            redirects: vec![(
                site("legacy"),
                def("shared.example.com", 443),
                redirect_target(),
            )],
            ..site_data(vec![], vec![])
        };
        let report = detect_conflicts(&apps, &data);
        assert_eq!(report.parties.len(), 2, "its TCP and its UDP claim");
        let (kept_apps, kept_site) = drop_conflicting(apps, data, &report);
        assert!(kept_apps.is_empty() && kept_site.redirects.is_empty());
    }

    fn l4_entry(name: &str, port: u16, proto: L4Proto) -> SiteL4Entry {
        SiteL4Entry {
            site_ingress: site(name),
            route: L4Route {
                port,
                proto,
                upstreams: vec!["[fd5e::1]:5432".to_owned()],
                http_service: None,
                terminate_tls: false,
                hostname: None,
            },
        }
    }

    fn site_data(forwards: Vec<(&str, IngressDef)>, l4: Vec<SiteL4Entry>) -> SiteProxyData {
        SiteProxyData {
            forwards: forwards
                .into_iter()
                .map(|(name, def)| (site(name), def, ServiceUpstream::default()))
                .collect(),
            redirects: vec![],
            l4_routes: l4,
            unresolved: vec![],
            created: Default::default(),
        }
    }

    fn first_install_first(app: &AppName) -> Option<i64> {
        match app.as_str() {
            "first" => Some(1),
            "second" => Some(2),
            _ => None,
        }
    }

    // spec: ING#claims-across-apps
    #[test]
    fn the_app_that_installed_first_keeps_a_shared_hostname_and_port() {
        let first = AppName::new("first").unwrap();
        let second = AppName::new("second").unwrap();
        let never = AppName::new("never").unwrap();
        let ingresses = vec![
            app_ingress(&never, def("shared.example.com", 443)),
            app_ingress(&second, def("shared.example.com", 443)),
            app_ingress(&first, def("shared.example.com", 443)),
            app_ingress(&second, def("shared.example.com", 8443)),
        ];

        let (kept, lost) = resolve_app_claims(ingresses, first_install_first);
        let kept: Vec<_> = kept
            .iter()
            .map(|i| (i.app.as_str(), i.def.port.get()))
            .collect();
        assert_eq!(kept, vec![("first", 443), ("second", 8443)]);
        let mut losers: Vec<_> = lost.iter().map(|l| l.app.as_str()).collect();
        losers.sort();
        assert_eq!(losers, vec!["never", "second"]);
        assert!(
            lost.iter()
                .all(|l| l.served.app == first && l.claim.port == 443)
        );

        // Once the served ingress stops claiming them, the next is served.
        let (kept, lost) = resolve_app_claims(
            vec![
                app_ingress(&never, def("shared.example.com", 443)),
                app_ingress(&second, def("shared.example.com", 443)),
            ],
            first_install_first,
        );
        assert_eq!(kept[0].app, second);
        assert_eq!(lost[0].app, never);
    }

    // spec: PRX#shared-ports
    // spec: ING#claims-across-apps
    #[test]
    fn apps_share_a_port_by_hostname_where_their_claims_are_of_one_kind() {
        let first = AppName::new("first").unwrap();
        let second = AppName::new("second").unwrap();
        let (kept, lost) = resolve_app_claims(
            vec![
                app_ingress(&first, tls_def("a.example.com", 443)),
                app_ingress(&second, def("b.example.com", 443)),
            ],
            first_install_first,
        );
        assert_eq!(kept.len(), 2, "TLS beside HTTPS on one port");
        assert!(lost.is_empty());
    }

    // spec: PRX#shared-ports
    // spec: ING#claims-across-apps
    #[test]
    fn pass_through_takes_its_whole_port_from_a_later_apps_ingress() {
        let first = AppName::new("first").unwrap();
        let second = AppName::new("second").unwrap();
        let (kept, lost) = resolve_app_claims(
            vec![
                app_ingress(&second, def("b.example.com", 443)),
                app_ingress(&first, pass_through_def("a.example.com", 443)),
            ],
            first_install_first,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].app, first);
        assert_eq!(lost[0].app, second);
        assert_eq!(
            lost[0].claim.to_string(),
            "tcp/443 (TLS b.example.com)",
            "names the port, the transport and the hostname"
        );
    }

    // spec: PRX#shared-ports
    #[test]
    fn an_ingress_left_out_is_left_out_whole_so_dtls_beside_http3_loses_its_tcp_claim_too() {
        let first = AppName::new("first").unwrap();
        let second = AppName::new("second").unwrap();
        let (kept, lost) = resolve_app_claims(
            vec![
                app_ingress(&first, dtls_def("voip.example.com", 443)),
                app_ingress(&second, def("web.example.com", 443)),
                // The HTTPS ingress's TCP claim must not keep this one out once
                // it is itself left out.
                app_ingress(&second, tls_def("db.example.com", 443)),
            ],
            first_install_first,
        );
        let kept: Vec<_> = kept.iter().map(|i| i.def.hostname.as_str()).collect();
        assert_eq!(kept, ["voip.example.com", "db.example.com"]);
        assert_eq!(lost.len(), 1);
        assert_eq!(
            lost[0].claim.to_string(),
            "udp/443 (HTTP/3 web.example.com)"
        );
    }

    // spec: PRX#shared-ports
    #[test]
    fn a_redirect_that_loses_is_left_out_alone() {
        let first = AppName::new("first").unwrap();
        let second = AppName::new("second").unwrap();
        let mut redirecting = def("b.example.com", 443);
        redirecting.redirect = Some(crate::defs::ingress::RedirectDef {
            port: Port::new(80).unwrap(),
            code: 307,
        });
        let (kept, lost) = resolve_app_claims(
            vec![
                app_ingress(&first, pass_through_def("a.example.com", 80)),
                app_ingress(&second, redirecting),
            ],
            first_install_first,
        );
        assert_eq!(kept.len(), 2);
        assert!(kept[1].def.redirect.is_none());
        assert!(lost[0].redirect);
    }

    #[test]
    fn no_conflict_when_disjoint() {
        let app = AppName::new("web").unwrap();
        let apps = vec![app_ingress(&app, def("a.example.com", 443))];
        let data = site_data(vec![("front", def("b.example.com", 8443))], vec![]);
        let report = detect_conflicts(&apps, &data);
        assert!(report.parties.is_empty());
    }

    // spec: SITE#ingress-conflicts
    #[test]
    fn an_app_ingress_and_an_attachment_for_one_hostname_and_port_are_both_left_out() {
        let app = AppName::new("web").unwrap();
        let apps = vec![app_ingress(&app, def("shared.example.com", 443))];
        let data = site_data(
            vec![
                ("front", def("shared.example.com", 443)),
                ("solo", def("solo.example.com", 8443)),
            ],
            vec![],
        );
        let report = detect_conflicts(&apps, &data);
        assert_eq!(report.parties.len(), 2, "its TCP and its UDP claim");
        assert_eq!(report.parties[0].site_ingress, site("front"));

        let (kept_apps, kept_site) = drop_conflicting(apps, data, &report);
        assert!(kept_apps.is_empty());
        assert_eq!(kept_site.forwards.len(), 1);
        assert_eq!(kept_site.forwards[0].0, site("solo"));
    }

    // spec: SITE#ingress-conflicts
    // spec: PRX#shared-ports
    #[test]
    fn app_and_attachment_serving_one_port_for_different_hostnames_do_not_conflict() {
        let app = AppName::new("web").unwrap();
        let apps = vec![app_ingress(&app, tls_def("a.example.com", 443))];
        let data = site_data(vec![("front", def("b.example.com", 443))], vec![]);
        assert!(detect_conflicts(&apps, &data).parties.is_empty());
    }

    // spec: SITE#ingress-conflicts
    #[test]
    fn a_pass_through_app_ingress_conflicts_with_a_tcp_attachment_on_its_port() {
        let app = AppName::new("web").unwrap();
        let apps = vec![app_ingress(&app, pass_through_def("a.example.com", 5432))];
        let data = site_data(vec![], vec![l4_entry("postgres", 5432, L4Proto::Tcp)]);
        let report = detect_conflicts(&apps, &data);
        assert_eq!(report.parties.len(), 1);
        assert_eq!(report.parties[0].site_ingress, site("postgres"));

        let (kept_apps, kept_site) = drop_conflicting(apps, data, &report);
        assert!(kept_apps.is_empty() && kept_site.l4_routes.is_empty());
    }

    // spec: SITE#ingress-conflicts
    #[test]
    fn a_dtls_app_ingress_conflicts_with_a_udp_attachment_but_not_a_tcp_one() {
        let app = AppName::new("web").unwrap();
        let apps = vec![app_ingress(&app, dtls_def("voip.example.com", 5684))];
        let data = site_data(vec![], vec![l4_entry("tcp", 5684, L4Proto::Tcp)]);
        assert!(detect_conflicts(&apps, &data).parties.is_empty());
        let data = site_data(vec![], vec![l4_entry("udp", 5684, L4Proto::Udp)]);
        assert_eq!(detect_conflicts(&apps, &data).parties.len(), 1);
    }

    // spec: SITE#ingress-conflicts
    #[test]
    fn dtls_conflicts_with_a_site_https_attachments_http3_claim() {
        let app = AppName::new("web").unwrap();
        let apps = vec![app_ingress(&app, dtls_def("voip.example.com", 443))];
        let data = site_data(vec![("front", def("web.example.com", 443))], vec![]);
        let report = detect_conflicts(&apps, &data);
        assert_eq!(report.parties.len(), 1);
        assert_eq!(
            report.parties[0].site_claim.to_string(),
            "udp/443 (HTTP/3 web.example.com)"
        );
    }

    fn created(
        entries: &[(&str, u16, AttachmentProtocol, &str)],
    ) -> std::collections::BTreeMap<(SiteIngressName, u16, AttachmentProtocol), String> {
        entries
            .iter()
            .map(|(name, port, protocol, at)| ((site(name), *port, *protocol), (*at).to_owned()))
            .collect()
    }

    // spec: SITE#ingress-conflicts
    #[test]
    fn the_site_ingress_whose_attachment_was_created_first_is_served() {
        let data = SiteProxyData {
            forwards: vec![
                (
                    site("second"),
                    def("shared.example.com", 443),
                    ServiceUpstream::default(),
                ),
                (
                    site("first"),
                    def("shared.example.com", 443),
                    ServiceUpstream::default(),
                ),
                (
                    site("second"),
                    def("shared.example.com", 8443),
                    ServiceUpstream::default(),
                ),
            ],
            redirects: vec![],
            l4_routes: vec![],
            unresolved: vec![],
            created: created(&[
                (
                    "first",
                    443,
                    AttachmentProtocol::Http,
                    "2026-01-01T00:00:00Z",
                ),
                (
                    "second",
                    443,
                    AttachmentProtocol::Http,
                    "2026-02-01T00:00:00Z",
                ),
                (
                    "second",
                    8443,
                    AttachmentProtocol::Http,
                    "2026-02-01T00:00:00Z",
                ),
            ]),
        };

        let (kept, lost) = resolve_site_claims(data);
        let served: Vec<_> = kept
            .forwards
            .iter()
            .map(|(n, d, _)| (n.as_str().to_owned(), d.port.get()))
            .collect();
        assert_eq!(
            served,
            vec![("first".to_owned(), 443), ("second".to_owned(), 8443)],
            "another port on the same hostname is unaffected"
        );
        assert_eq!(lost.len(), 1, "the attachment is left out once, whole");
        assert!(lost.iter().all(|l| l.site_ingress == site("second")));
        assert!(lost.iter().all(|l| l.served == site("first")));
        assert!(lost.iter().all(|l| l.claim.port == 443));
        assert!(lost.iter().all(|l| l.served_claim.port == 443));

        // Once the served attachment no longer claims the pair, the other is
        // served.
        let data = SiteProxyData {
            forwards: vec![(
                site("second"),
                def("shared.example.com", 443),
                ServiceUpstream::default(),
            )],
            redirects: vec![],
            l4_routes: vec![],
            unresolved: vec![],
            created: created(&[(
                "second",
                443,
                AttachmentProtocol::Http,
                "2026-02-01T00:00:00Z",
            )]),
        };
        let (kept, lost) = resolve_site_claims(data);
        assert_eq!(kept.forwards.len(), 1);
        assert!(lost.is_empty());
    }

    // spec: SITE#ingress-conflicts
    #[test]
    fn two_attachments_of_one_site_ingress_conflicting_on_a_port_serve_the_one_created_first() {
        // An HTTPS attachment claims HTTP/3 on its UDP port, which a `udp`
        // attachment of the same site ingress claims whole.
        let data = SiteProxyData {
            created: created(&[
                ("edge", 443, AttachmentProtocol::Udp, "2026-01-01T00:00:00Z"),
                (
                    "edge",
                    443,
                    AttachmentProtocol::Http,
                    "2026-02-01T00:00:00Z",
                ),
            ]),
            ..site_data(
                vec![("edge", def("edge.example.com", 443))],
                vec![l4_entry("edge", 443, L4Proto::Udp)],
            )
        };
        let (kept, lost) = resolve_site_claims(data);
        assert_eq!(kept.l4_routes.len(), 1, "the udp attachment came first");
        assert!(
            kept.forwards.is_empty(),
            "the HTTPS attachment is left out whole"
        );
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].site_ingress, site("edge"));
        assert_eq!(lost[0].served, site("edge"));
        assert_eq!(
            lost[0].claim.to_string(),
            "udp/443 (HTTP/3 edge.example.com)"
        );
    }

    // spec: SITE#ingress-conflicts
    // spec: PRX#shared-ports
    #[test]
    fn site_attachments_for_different_hostnames_share_a_port() {
        let data = site_data(
            vec![
                ("one", def("one.example.com", 443)),
                ("two", def("two.example.com", 443)),
            ],
            vec![],
        );
        let (kept, lost) = resolve_site_claims(data);
        assert_eq!(kept.forwards.len(), 2);
        assert!(lost.is_empty());
    }

    // spec: PRX#shared-ports
    #[test]
    fn an_app_ingress_redirect_conflicts_with_a_plaintext_attachment_on_its_port() {
        let app = AppName::new("web").unwrap();
        let mut ingress = def("clinic.example.com", 443);
        ingress.redirect = Some(crate::defs::ingress::RedirectDef {
            port: Port::new(80).unwrap(),
            code: 307,
        });
        let apps = vec![app_ingress(&app, ingress)];
        let data = site_data(
            vec![
                ("plain", plaintext("clinic.example.com", 80)),
                // A TLS attachment for another hostname on the redirect's
                // port is not a plaintext ingress, but it is a claim of
                // another kind on the same TCP port.
                ("tls", def("other.example.com", 80)),
                // Plaintext for another hostname shares the port.
                ("other", plaintext("other.example.com", 80)),
            ],
            vec![],
        );

        let report = detect_conflicts(&apps, &data);
        let sites: BTreeSet<_> = report
            .parties
            .iter()
            .map(|p| p.site_ingress.as_str().to_owned())
            .collect();
        assert_eq!(
            sites,
            BTreeSet::from(["plain".to_owned(), "tls".to_owned()])
        );
        assert!(report.parties.iter().all(|p| p.redirect));

        // The ingress keeps serving; only its redirect and the attachments go.
        let (kept_apps, kept_site) = drop_conflicting(apps, data, &report);
        assert_eq!(kept_apps.len(), 1);
        assert!(kept_apps[0].def.redirect.is_none());
        let kept: Vec<_> = kept_site
            .forwards
            .iter()
            .map(|(n, _, _)| n.as_str())
            .collect();
        assert_eq!(kept, ["other"]);
    }
}
