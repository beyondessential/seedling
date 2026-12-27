//! Where the proxy listens for each HTTP service: what the proxy serves, and
//! what the data plane in force may still direct to its listener ports.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
};

use crate::system::types::{HttpServiceRef, L4Proto, ProxyConfig, ServiceListener};

/// The ports listeners are given. They start above the range the kernel gives
/// outgoing connections from, which the proxy makes many of.
const PORTS: RangeInclusive<u16> = 61000..=65535;

/// One listener as the translation rules name it.
pub(super) type ListenerPort = (HttpServiceRef, u16);

/// One redirection to the proxy: the port redirected, and the transport it is
/// redirected on. A port carries a claim per transport, so the two go
/// together.
// spec: INFRA#ingress-redirection
pub(super) type Redirection = (u16, L4Proto);

/// What the rules the runtime last applied direct to the proxy.
#[derive(Debug, Default, Clone)]
pub(super) struct RulesReach {
    /// The listeners they send an HTTP service's traffic to.
    pub listeners: BTreeSet<ListenerPort>,
    /// What they redirect to the proxy for an ingress, which the proxy answers
    /// with whatever it has bound there.
    pub redirected: BTreeSet<Redirection>,
}

/// What the proxy serves, and what the data plane in force may direct to its
/// listener ports.
///
/// The two are different facts and are learnt in different ways. What the
/// proxy serves is the configuration this run gave it, or the one recorded for
/// the run before; it is lost whenever the proxy is replaced. What the data
/// plane may direct to a listener port is the reach of the rules in force and
/// of the mount translations held for live shell sessions, which sit in the
/// kernel whatever becomes of the proxy, and which this run establishes only
/// by applying rules of its own.
#[derive(Debug, Default)]
pub(super) struct Ledger {
    /// The listeners of the last configuration this run knows the proxy to
    /// have been given: the one it took, or the one recorded for the run
    /// before. A kept listener whose service is gone is served from these.
    known: Vec<ServiceListener>,
    /// The listeners the proxy serves. `None` where that is not established.
    served: Option<BTreeSet<ListenerPort>>,
    /// Whether the record holds every listener the proxy serves.
    recorded: bool,
    /// The port each service's traffic was last to be sent to. A service that
    /// has moved holds a listener at the port it is leaving as well, and this
    /// is the other one, so that the service is not moved back to it.
    serving: BTreeMap<HttpServiceRef, u16>,
    /// The listeners the data plane in force may send a service's traffic to.
    /// `None` where that is not established, the record of a proxy that was
    /// already running not having parsed: the rules in force stand in the
    /// kernel and name listeners only the record held.
    reaches: Option<BTreeSet<ListenerPort>>,
    /// What the rules in force redirect to the proxy. `None` before this run
    /// has applied rules of its own, when what the rules in force redirect is
    /// not established.
    redirected: Option<BTreeSet<Redirection>>,
}

/// The listeners for one configuration.
#[derive(Debug, Default)]
pub(super) struct Assignment {
    /// Every listener the proxy is to serve: one for each service served, and
    /// those kept for the data plane in force.
    pub listeners: Vec<ServiceListener>,
    /// Where each service served is to be reached now, which this tick's rules
    /// follow. A service that has just moved off a port an ingress claims has
    /// a listener at both, and only the one here is to be sent traffic.
    pub ports: BTreeMap<HttpServiceRef, u16>,
    /// The services there was no port left for.
    pub unserved: Vec<HttpServiceRef>,
    /// The services left unserved for this tick alone, because what the data
    /// plane in force directs to the proxy is not established and no port can
    /// therefore be given out. The rules this tick applies establish it.
    pub waiting: Vec<HttpServiceRef>,
    /// Ports an ingress claims that the data plane in force may still direct
    /// to the proxy. The ingress is left out of the configuration while they
    /// do.
    pub held_back: BTreeSet<u16>,
}

impl Ledger {
    /// The ledger of a run that has applied nothing yet.
    ///
    /// `keep` holds the listeners the rules an earlier run applied may still
    /// send a service's traffic to, which the configuration last recorded for
    /// the proxy names, and is `None` where the record did not parse and those
    /// listeners are not known at all. `served` holds the listeners the proxy
    /// serves as it is handed over, `None` where that is not established.
    ///
    /// Which of two listeners of one service the run before was sending
    /// traffic to is not known, so the higher is taken, which is where a
    /// service that had just moved is served. With no rules of this run's own
    /// applied both listeners are kept whichever is chosen, and an ingress
    /// claiming the one taken moves the service to the other.
    // spec: INFRA#what-the-proxy-serves
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    pub fn resumed(keep: Option<&[ServiceListener]>, served: Option<&[ServiceListener]>) -> Self {
        let known: Vec<ServiceListener> = keep.unwrap_or_default().to_vec();
        // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
        // Every one of them is kept until rules of this run's own do not name
        // it, whatever the proxy is serving now.
        let reaches: Option<BTreeSet<ListenerPort>> = keep.map(|_| {
            known
                .iter()
                .map(|l| (l.service.clone(), l.port))
                .collect::<BTreeSet<ListenerPort>>()
        });
        let mut serving: BTreeMap<HttpServiceRef, u16> = BTreeMap::new();
        for (service, port) in reaches.iter().flatten() {
            let held = serving.entry(service.clone()).or_insert(0);
            *held = (*held).max(*port);
        }
        Self {
            known,
            served: served.map(listener_ports),
            // The record holds at least what the proxy serves: it is either
            // where what it serves was read from, or what was replayed into a
            // proxy this run started.
            recorded: true,
            serving,
            reaches,
            // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
            // What the rules in force redirect is recorded nowhere, so until
            // this run has applied rules of its own, no port is free to give
            // to anything that is not already served there.
            redirected: None,
        }
    }

    /// The proxy was started or replaced and given `given`, so it serves that
    /// and nothing else.
    ///
    /// What the data plane in force directs to the proxy is untouched: its
    /// rules and session translations are in the kernel whatever became of the
    /// proxy, and so are the listeners they name.
    // spec: INFRA#what-the-proxy-serves
    pub fn proxy_restarted(&mut self, given: &[ServiceListener]) {
        self.served = Some(listener_ports(given));
        // What a proxy is given on being started or replaced is the recorded
        // configuration, or nothing.
        self.recorded = true;
    }

    /// A proxy an iteration started without reporting what came of it was
    /// found running, so it was given no configuration and serves nothing.
    ///
    /// Whether the record holds what the proxy serves is not settled by this:
    /// a configuration this run applied and could not record is still
    /// unrecorded, and the hold that follows from it stands.
    // spec: INFRA#what-the-proxy-serves
    pub fn proxy_found_given_nothing(&mut self) {
        self.served = Some(BTreeSet::new());
    }

    /// The proxy took `config`, serving each of `serving`'s services at its
    /// port. What it took is not recorded until [`Ledger::configuration_recorded`].
    pub fn proxy_took(&mut self, config: &ProxyConfig, serving: &BTreeMap<HttpServiceRef, u16>) {
        self.known.clone_from(&config.service_listeners);
        self.served = Some(listener_ports(&config.service_listeners));
        self.serving.clone_from(serving);
        self.recorded = false;
    }

    /// The configuration the proxy took was recorded.
    // spec: INFRA#what-the-proxy-serves
    pub fn configuration_recorded(&mut self) {
        self.recorded = true;
    }

    /// Whether the record holds every listener the proxy serves, which is all
    /// a restarted runtime has to tell what the proxy it finds serves.
    // spec: INFRA#what-the-proxy-serves
    pub fn is_recorded(&self) -> bool {
        self.recorded
    }

    /// Whether what the proxy serves is established. It is not where the
    /// record of a proxy that was already running could not be parsed, until
    /// the proxy takes a configuration of this run's own.
    // spec: INFRA#what-the-proxy-serves
    pub fn serving_established(&self) -> bool {
        self.served.is_some()
    }

    /// The host took rules reaching `reach`.
    pub fn rules_took(&mut self, reach: RulesReach) {
        self.reaches = Some(reach.listeners);
        self.redirected = Some(reach.redirected);
    }

    /// Whether the listeners the data plane in force may send a service's
    /// traffic to are established. They are not where the record of a proxy
    /// that was already running could not be parsed, until this run has
    /// applied rules of its own.
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    pub fn reach_established(&self) -> bool {
        self.reaches.is_some()
    }

    /// Whether the proxy serves every one of `named`.
    // spec: INFRA#what-the-proxy-serves
    pub fn proxy_serves(&self, named: &BTreeSet<ListenerPort>) -> bool {
        match &self.served {
            Some(served) => named.is_subset(served),
            // Not established: rules that name no listener are still safe.
            None => named.is_empty(),
        }
    }

    /// Whether the proxy is known to serve an HTTP service's listener at any
    /// of `ports`, which are to be redirected to it for an ingress.
    ///
    /// The proxy answers a redirected port with whatever it has bound there,
    /// so a port it serves a listener at would carry the network to that
    /// service as though the request had come from the host.
    // spec: INFRA#ingress-redirection
    pub fn serves_a_listener_at(&self, ports: &BTreeSet<u16>) -> bool {
        self.served
            .as_ref()
            .is_some_and(|served| served.iter().any(|(_, port)| ports.contains(port)))
    }

    /// Whether the rules in force already redirect every one of `redirected`,
    /// so that applying them directs nothing to the proxy that is not directed
    /// there now. Withdrawing a redirection takes nothing new to the proxy.
    ///
    /// A port redirected on one transport says nothing of the other: the claim
    /// the proxy serves is per transport too.
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // spec: INFRA#ingress-redirection
    pub fn redirection_is_in_force(&self, redirected: &BTreeSet<Redirection>) -> bool {
        match &self.redirected {
            Some(in_force) => redirected.is_subset(in_force),
            // Before this run has applied rules of its own, what the rules in
            // force redirect is not established, so only redirecting nothing
            // is known to take nothing new to the proxy.
            None => redirected.is_empty(),
        }
    }

    /// Give each of `wanted` a port, and keep the listeners the data plane in
    /// force may still direct traffic to.
    ///
    /// `claimed` holds the ports the ingresses of this tick claim, and
    /// `sessions` the listener ports the mount translations the data plane
    /// holds for live shell sessions send traffic to.
    ///
    /// A service keeps the port it is served at. No service is served at a
    /// port in `claimed`, which ingresses are served at: one that was takes
    /// another, and the one it was at is kept, and the port held back from the
    /// ingress, while the data plane in force may still direct the service's
    /// traffic there.
    // spec: PRX#http-service-serving
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    pub fn assign(
        &self,
        wanted: Vec<WantedListener>,
        claimed: &BTreeSet<u16>,
        sessions: &BTreeSet<u16>,
    ) -> Assignment {
        // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
        // Every listener the data plane in force may send a service's traffic
        // to is kept, whatever this tick would otherwise stop serving it for:
        // its port claimed by an ingress, its service gone, or its service
        // moved off it and the ingress that made it move gone again. Dropping
        // one would leave the rules, or a live session's mounts, sending that
        // service's traffic to whatever takes the port next, an ingress's own
        // server among them.
        let kept: Vec<&ServiceListener> = self
            .known
            .iter()
            .filter(|l| {
                self.reaches
                    .as_ref()
                    .is_some_and(|reaches| reaches.contains(&(l.service.clone(), l.port)))
                    || sessions.contains(&l.port)
            })
            .collect();

        // Where each service is served now, unless an ingress has come to
        // claim that port.
        // spec: PRX#http-service-serving
        // An ingress claiming it moves the service to another of its kept
        // listeners where it has one: the proxy serves the service there
        // already, so the rules follow it at once rather than the service
        // waiting for a port. A service resumed from the record has two
        // listeners whenever it was moving when the run before it ended, and
        // which of them that run was sending traffic to is not known.
        let held: BTreeMap<&HttpServiceRef, u16> = self
            .serving
            .iter()
            .filter_map(|(service, port)| {
                let port = match claimed.contains(port) {
                    false => *port,
                    true => kept
                        .iter()
                        .filter(|l| &l.service == service && !claimed.contains(&l.port))
                        .map(|l| l.port)
                        .min()?,
                };
                Some((service, port))
            })
            .collect();

        let mut taken: BTreeSet<u16> = claimed.clone();
        taken.extend(kept.iter().map(|l| l.port));
        taken.extend(sessions.iter().copied());
        taken.extend(wanted.iter().filter_map(|w| held.get(&w.service)));
        // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
        // A port goes to a service that is not already served there only where
        // the rules in force are this run's own and direct nothing to it. The
        // ingress redirections of an earlier run's rules stand in the kernel
        // and are recorded nowhere, so before this run has applied rules there
        // is no port it can tell is free.
        let mut free = self.redirected.as_ref().map(|redirected| {
            // A port redirected on any transport is the proxy's to answer at,
            // whichever transport a listener there would take.
            let ports: BTreeSet<u16> = redirected.iter().map(|(port, _)| *port).collect();
            PORTS.filter(move |port| !taken.contains(port) && !ports.contains(port))
        });

        let mut ports: BTreeMap<HttpServiceRef, u16> = BTreeMap::new();
        let mut unserved: Vec<HttpServiceRef> = Vec::new();
        let mut waiting: Vec<HttpServiceRef> = Vec::new();
        for want in &wanted {
            let port = held
                .get(&want.service)
                .copied()
                .or_else(|| free.as_mut().and_then(Iterator::next));
            match port {
                Some(port) => {
                    ports.insert(want.service.clone(), port);
                }
                // spec: PRX#http-service-serving
                None if free.is_some() => unserved.push(want.service.clone()),
                // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
                None => waiting.push(want.service.clone()),
            }
        }

        let wanted_by_service: BTreeMap<&HttpServiceRef, &WantedListener> =
            wanted.iter().map(|want| (&want.service, want)).collect();
        let mut listeners: Vec<ServiceListener> = Vec::new();
        for listener in kept {
            if ports.get(&listener.service) == Some(&listener.port) {
                // Served below, from this tick's declaration.
                continue;
            }
            // spec: PRX#http-service-serving
            // A kept listener of a service still served answers for what that
            // service is this tick, not for what it was when the proxy was
            // given the listener: the pods it reached may be gone.
            listeners.push(match wanted_by_service.get(&listener.service) {
                Some(want) => ServiceListener {
                    service: listener.service.clone(),
                    port: listener.port,
                    service_port: want.service_port,
                    routes: want.routes.clone(),
                },
                None => listener.clone(),
            });
        }
        // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
        // An ingress claiming a port the data plane in force may direct to the
        // proxy waits, whether a listener is kept there or a live session's
        // mounts alone hold it.
        let mut held_back: BTreeSet<u16> = listeners
            .iter()
            .map(|l| l.port)
            .chain(sessions.iter().copied())
            .filter(|port| claimed.contains(port))
            .collect();
        // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
        // Where the listeners the rules in force send a service's traffic to
        // are not known at all, any port of the range may be one of them, so
        // every claim within it waits for rules of this run's own.
        if self.reaches.is_none() {
            held_back.extend(claimed.iter().copied().filter(|port| PORTS.contains(port)));
        }

        for WantedListener {
            service,
            service_port,
            routes,
        } in wanted
        {
            if let Some(&port) = ports.get(&service) {
                listeners.push(ServiceListener {
                    service,
                    port,
                    service_port,
                    routes,
                });
            }
        }
        listeners.sort_by_key(|l| l.port);
        Assignment {
            listeners,
            ports,
            unserved,
            waiting,
            held_back,
        }
    }
}

fn listener_ports(listeners: &[ServiceListener]) -> BTreeSet<ListenerPort> {
    listeners
        .iter()
        .map(|l| (l.service.clone(), l.port))
        .collect()
}

/// An HTTP service to be served, before it has a port.
#[derive(Debug, Clone)]
pub(super) struct WantedListener {
    pub service: HttpServiceRef,
    pub service_port: u16,
    pub routes: Vec<crate::system::types::ProxyRoute>,
}

#[cfg(test)]
pub(super) mod tests {
    use seedling_protocol::names::AppName;

    use super::*;
    use crate::defs::service::ServiceId;

    /// A ledger of a run that has applied rules of its own reaching nothing,
    /// on a host where the proxy serves nothing.
    pub(in crate::system) fn started() -> Ledger {
        let mut ledger = Ledger::resumed(Some(&[]), Some(&[]));
        ledger.rules_took(RulesReach::default());
        ledger
    }

    fn service(name: &str) -> HttpServiceRef {
        HttpServiceRef {
            app: AppName::new_unchecked("shop"),
            service: ServiceId::named(name),
        }
    }

    fn wanted(names: &[&str]) -> Vec<WantedListener> {
        names
            .iter()
            .map(|name| WantedListener {
                service: service(name),
                service_port: 80,
                routes: Vec::new(),
            })
            .collect()
    }

    fn ports(assignment: &Assignment) -> BTreeMap<String, u16> {
        assignment
            .listeners
            .iter()
            .map(|l| (l.service.service.to_string(), l.port))
            .collect()
    }

    fn assign(ledger: &Ledger, names: &[&str], claimed: &BTreeSet<u16>) -> Assignment {
        ledger.assign(wanted(names), claimed, &BTreeSet::new())
    }

    fn took(ledger: &mut Ledger, assignment: Assignment) {
        ledger.proxy_took(
            &ProxyConfig {
                service_listeners: assignment.listeners,
                ..Default::default()
            },
            &assignment.ports,
        );
        ledger.configuration_recorded();
    }

    fn reaching(assignment: &Assignment) -> RulesReach {
        RulesReach {
            listeners: assignment
                .listeners
                .iter()
                .map(|l| (l.service.clone(), l.port))
                .collect(),
            redirected: BTreeSet::new(),
        }
    }

    fn config(listeners: Vec<ServiceListener>) -> ProxyConfig {
        ProxyConfig {
            service_listeners: listeners,
            ..Default::default()
        }
    }

    // spec: PRX#http-service-serving
    #[test]
    fn a_listener_keeps_its_port_and_is_never_at_an_ingress_s() {
        let mut ledger = started();
        let claimed = BTreeSet::from([443, 61000]);
        let first = assign(&ledger, &["web"], &claimed);
        assert_eq!(ports(&first), BTreeMap::from([("web".to_owned(), 61001)]));
        took(&mut ledger, first);

        // Whatever else is declared, or freed.
        let second = assign(&ledger, &["api", "web"], &BTreeSet::new());
        assert_eq!(
            ports(&second),
            BTreeMap::from([("api".to_owned(), 61000), ("web".to_owned(), 61001)])
        );
        took(&mut ledger, second);

        // An ingress declared at its port later has the port.
        let third = assign(&ledger, &["api", "web"], &BTreeSet::from([61001]));
        assert_eq!(
            ports(&third),
            BTreeMap::from([("api".to_owned(), 61000), ("web".to_owned(), 61002)])
        );
    }

    // spec: PRX#http-service-serving
    #[test]
    fn a_service_with_no_port_left_is_unserved_and_the_rest_are_not() {
        let ledger = started();
        let claimed: BTreeSet<u16> = (61001..=65535).collect();
        let assignment = assign(&ledger, &["api", "web"], &claimed);
        assert_eq!(
            ports(&assignment),
            BTreeMap::from([("api".to_owned(), 61000)])
        );
        assert_eq!(assignment.unserved, [service("web")]);
        assert!(assignment.waiting.is_empty(), "the range is exhausted");
        assert!(
            assign(&ledger, &["web"], &BTreeSet::new())
                .unserved
                .is_empty()
        );
    }

    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // The rules in force redirect the port of an ingress declared within the
    // listener range. The tick the ingress is removed the port stops being
    // claimed, and giving it to a service would have the service's listener
    // answer the network at a port the kernel still redirects.
    #[test]
    fn a_port_the_rules_in_force_redirect_is_not_given_to_a_service() {
        let mut ledger = started();
        let first = assign(&ledger, &["web"], &BTreeSet::from([61000]));
        took(&mut ledger, first);
        ledger.rules_took(RulesReach {
            listeners: BTreeSet::from([(service("web"), 61001)]),
            redirected: BTreeSet::from([(443, L4Proto::Tcp), (61000, L4Proto::Tcp)]),
        });

        let after = assign(&ledger, &["api", "web"], &BTreeSet::new());
        assert_eq!(
            ports(&after),
            BTreeMap::from([("api".to_owned(), 61002), ("web".to_owned(), 61001)]),
            "the redirected port is not handed out"
        );

        // Once rules that do not redirect it have been applied, it is free.
        ledger.rules_took(RulesReach {
            listeners: BTreeSet::from([(service("web"), 61001)]),
            redirected: BTreeSet::new(),
        });
        assert_eq!(
            ports(&assign(&ledger, &["api", "web"], &BTreeSet::new())),
            BTreeMap::from([("api".to_owned(), 61000), ("web".to_owned(), 61001)])
        );
    }

    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // spec: INFRA#ingress-redirection
    // A claim is on a port and a transport, so an ingress that adds UDP to a
    // port the rules in force redirect over TCP takes something new to the
    // proxy, which a proxy that has not taken this tick's configuration does
    // not serve a claim on.
    #[test]
    fn a_redirection_in_force_is_of_one_transport_alone() {
        let mut ledger = started();
        ledger.rules_took(RulesReach {
            listeners: BTreeSet::new(),
            redirected: BTreeSet::from([(443, L4Proto::Tcp)]),
        });
        assert!(ledger.redirection_is_in_force(&BTreeSet::from([(443, L4Proto::Tcp)])));
        assert!(
            !ledger.redirection_is_in_force(&BTreeSet::from([
                (443, L4Proto::Tcp),
                (443, L4Proto::Udp)
            ])),
            "the rules in force redirect nothing on UDP there"
        );
    }

    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // A live session's mount translations are written apart from the rules and
    // may be left behind on a port the rules no longer name.
    #[test]
    fn a_port_a_live_session_s_mounts_still_reach_is_not_given_away() {
        let mut ledger = started();
        let first = assign(&ledger, &["web"], &BTreeSet::new());
        took(&mut ledger, first);
        ledger.rules_took(reaching(&assign(&ledger, &["web"], &BTreeSet::new())));
        // The rules have moved on; a session's translations have not.
        ledger.rules_took(RulesReach::default());
        let sessions = BTreeSet::from([61000]);

        let after = ledger.assign(wanted(&["api"]), &BTreeSet::new(), &sessions);
        assert_eq!(
            ports(&after),
            BTreeMap::from([("api".to_owned(), 61001), ("web".to_owned(), 61000)]),
            "the session's port is neither given away nor stopped being served"
        );
        let claiming = BTreeSet::from([61000]);
        assert_eq!(
            ledger
                .assign(wanted(&["api"]), &claiming, &sessions)
                .held_back,
            claiming,
            "nor does an ingress claiming it take it"
        );
    }

    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    #[test]
    fn a_removed_listener_stays_until_rules_without_it_are_applied() {
        let mut ledger = started();
        let both = assign(&ledger, &["api", "web"], &BTreeSet::new());
        let reach = reaching(&both);
        took(&mut ledger, both);
        ledger.rules_took(reach);

        for _ in 0..2 {
            let without = assign(&ledger, &["web"], &BTreeSet::new());
            assert_eq!(ports(&without).len(), 2, "the rules in force still name it");
            took(&mut ledger, without);
        }
        ledger.rules_took(RulesReach {
            listeners: BTreeSet::from([(service("web"), 61001)]),
            redirected: BTreeSet::new(),
        });
        let after = assign(&ledger, &["web"], &BTreeSet::new());
        assert_eq!(ports(&after), BTreeMap::from([("web".to_owned(), 61001)]));
    }

    // spec: PRX#http-service-serving
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // The rules in force send the service's traffic to the port the ingress
    // has come to claim. Dropping the listener would hand that traffic to the
    // ingress's own server, which for one forwarding elsewhere is another
    // app's, so the listener stays and the ingress waits. The service takes a
    // second port at once, so that this tick's rules move to it and the next
    // tick has the claimed port to give.
    #[test]
    fn an_ingress_waits_for_the_rules_to_leave_the_listener_s_port() {
        let mut ledger = started();
        let first = assign(&ledger, &["web"], &BTreeSet::new());
        assert_eq!(ports(&first), BTreeMap::from([("web".to_owned(), 61000)]));
        let reach = reaching(&first);
        took(&mut ledger, first);
        ledger.rules_took(reach);

        let claimed = BTreeSet::from([61000]);
        let moved = assign(&ledger, &["web"], &claimed);
        assert_eq!(
            moved.held_back, claimed,
            "the ingress does not get the port"
        );
        assert_eq!(
            moved.ports,
            BTreeMap::from([(service("web"), 61001)]),
            "this tick's rules send the service's traffic to its new port"
        );
        assert_eq!(
            moved.listeners.iter().map(|l| l.port).collect::<Vec<_>>(),
            [61000, 61001],
            "and the proxy serves it at both until the rules have moved"
        );
        took(&mut ledger, moved);
        ledger.rules_took(RulesReach {
            listeners: BTreeSet::from([(service("web"), 61001)]),
            redirected: BTreeSet::new(),
        });

        let after = assign(&ledger, &["web"], &claimed);
        assert!(after.held_back.is_empty(), "the ingress has the port now");
        assert_eq!(ports(&after), BTreeMap::from([("web".to_owned(), 61001)]));
    }

    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // The rules' coverage is weaker than the proxy's, so a tick that applies
    // the configuration and withholds the rules is ordinary. The listener the
    // service moved off is the one the rules in force still send its traffic
    // to, and it stays until rules that do not name it are applied, whatever
    // becomes of the ingress whose claim made the service move.
    #[test]
    fn a_listener_the_rules_still_name_stays_when_the_claim_is_withdrawn() {
        let mut ledger = started();
        let first = assign(&ledger, &["web"], &BTreeSet::new());
        let reach = reaching(&first);
        took(&mut ledger, first);
        ledger.rules_took(reach);

        // The proxy takes the move; the rules are withheld this tick.
        let moved = assign(&ledger, &["web"], &BTreeSet::from([61000]));
        assert_eq!(moved.ports, BTreeMap::from([(service("web"), 61001)]));
        took(&mut ledger, moved);

        let withdrawn = assign(&ledger, &["web"], &BTreeSet::new());
        assert_eq!(
            withdrawn.ports,
            BTreeMap::from([(service("web"), 61001)]),
            "the service stays where this tick's rules were to send it"
        );
        assert_eq!(
            withdrawn
                .listeners
                .iter()
                .map(|l| l.port)
                .collect::<Vec<_>>(),
            [61000, 61001],
            "and the port the rules in force still name is not given up"
        );
    }

    // spec: PRX#http-service-serving
    // A kept listener answers for what its service is now: an ingress served
    // at the port it is leaving would otherwise be served stale routes, and a
    // service that moved off a claimed port would go on reaching the pods of
    // the tick it moved in.
    #[test]
    fn a_kept_listener_of_a_served_service_takes_this_tick_s_routes() {
        use crate::system::types::{ProxyRoute, ProxyRouteHandler};

        let route = |prefix: &str| ProxyRoute {
            prefix: prefix.to_owned(),
            handler: ProxyRouteHandler::Redirect {
                url: "https://example.net".to_owned(),
                code: 308,
                preserve_path: false,
            },
        };
        let with_routes = |service_port, prefix: &str| {
            vec![WantedListener {
                service: service("web"),
                service_port,
                routes: vec![route(prefix)],
            }]
        };

        let mut ledger = started();
        let first = ledger.assign(with_routes(80, "/old"), &BTreeSet::new(), &BTreeSet::new());
        let reach = reaching(&first);
        took(&mut ledger, first);
        ledger.rules_took(reach);

        let moved = ledger.assign(
            with_routes(8080, "/new"),
            &BTreeSet::from([61000]),
            &BTreeSet::new(),
        );
        let kept = moved.listeners.iter().find(|l| l.port == 61000).unwrap();
        assert_eq!(kept.service_port, 8080);
        assert_eq!(
            kept.routes.iter().map(|r| &r.prefix).collect::<Vec<_>>(),
            ["/new"]
        );
    }

    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // A service that is gone keeps its listener while the rules name it, port
    // claimed or not: the claim is what makes dropping it dangerous.
    #[test]
    fn a_removed_service_s_listener_is_kept_even_where_an_ingress_claims_it() {
        let mut ledger = started();
        let both = assign(&ledger, &["api", "web"], &BTreeSet::new());
        let reach = reaching(&both);
        took(&mut ledger, both);
        ledger.rules_took(reach);

        let without = assign(&ledger, &["web"], &BTreeSet::from([61000]));
        assert_eq!(
            without.listeners.iter().map(|l| l.port).collect::<Vec<_>>(),
            [61000, 61001],
            "the gone service keeps the port the rules still name"
        );
        assert_eq!(without.held_back, BTreeSet::from([61000]));
    }

    // spec: INFRA#what-the-proxy-serves
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    #[test]
    fn a_restarted_daemon_keeps_every_recorded_listener_and_gives_out_no_port() {
        let mut before = started();
        let both = assign(&before, &["api", "web"], &BTreeSet::new());
        let recorded = config(both.listeners.clone());
        before.proxy_took(&recorded, &both.ports);

        let mut ledger = Ledger::resumed(
            Some(&recorded.service_listeners),
            Some(&recorded.service_listeners),
        );
        assert!(ledger.proxy_serves(&reaching(&both).listeners));
        let resumed = assign(&ledger, &["web"], &BTreeSet::new());
        assert_eq!(
            ports(&resumed),
            ports(&both),
            "the recorded listeners are kept, the declared service where it was"
        );
        assert_eq!(
            assign(&ledger, &["web", "new"], &BTreeSet::new()).waiting,
            [service("new")],
            "and a service with no recorded port waits for rules of this run's own"
        );
        took(&mut ledger, resumed);
        ledger.rules_took(RulesReach {
            listeners: BTreeSet::from([(service("web"), 61001)]),
            redirected: BTreeSet::new(),
        });
        let after = assign(&ledger, &["web", "new"], &BTreeSet::new());
        assert_eq!(
            ports(&after),
            BTreeMap::from([("web".to_owned(), 61001), ("new".to_owned(), 61000)])
        );
        assert!(after.waiting.is_empty());
    }

    // spec: PRX#http-service-serving
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // A service moving to a free port lower than the one it is leaving is
    // resumed at the higher of the two, which is the port the ingress that
    // made it move still claims. The service is served at its other kept
    // listener, which the proxy serves it at already, rather than waiting for
    // a port no iteration before this run's own rules can hand out.
    #[test]
    fn a_resumed_service_whose_port_an_ingress_claims_moves_to_its_other_listener() {
        let listener = |port| ServiceListener {
            service: service("web"),
            port,
            service_port: 80,
            routes: Vec::new(),
        };
        let recorded = vec![listener(61000), listener(61005)];
        let ledger = Ledger::resumed(Some(&recorded), Some(&recorded));

        let assignment = assign(&ledger, &["web"], &BTreeSet::from([61005]));
        assert_eq!(
            assignment.ports,
            BTreeMap::from([(service("web"), 61000)]),
            "this tick's rules send the service's traffic to its unclaimed listener"
        );
        assert!(
            assignment.waiting.is_empty() && assignment.unserved.is_empty(),
            "nothing waits for a port"
        );
        assert_eq!(
            assignment
                .listeners
                .iter()
                .map(|l| l.port)
                .collect::<Vec<_>>(),
            [61000, 61005],
            "and both listeners are kept while the rules in force may name either"
        );
        assert_eq!(
            assignment.held_back,
            BTreeSet::from([61005]),
            "the ingress waits for the rules to leave the port"
        );
    }

    // spec: INFRA#what-the-proxy-serves
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // A proxy that rejected the replayed configuration serves nothing, which
    // says nothing about the rules in force: they are in the kernel, and the
    // record is what names the listeners they may send traffic to.
    #[test]
    fn a_proxy_that_took_no_replay_still_keeps_the_recorded_listeners() {
        let mut before = started();
        let both = assign(&before, &["api", "web"], &BTreeSet::new());
        let recorded = config(both.listeners.clone());
        before.proxy_took(&recorded, &both.ports);

        let ledger = Ledger::resumed(Some(&recorded.service_listeners), Some(&[]));
        assert!(
            !ledger.proxy_serves(&reaching(&both).listeners),
            "the proxy serves nothing"
        );
        let resumed = assign(&ledger, &["api", "web"], &BTreeSet::new());
        assert_eq!(
            ports(&resumed),
            ports(&both),
            "but the services are served again where the rules in force send them"
        );
    }

    // spec: INFRA#what-the-proxy-serves
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // Where the record cannot be parsed, neither what the proxy serves nor
    // what the rules in force reach is known: no HTTP service is served, and
    // the rules this tick applies establish both.
    #[test]
    fn a_runtime_with_no_record_to_resume_from_serves_no_http_service() {
        let mut ledger = Ledger::resumed(Some(&[]), None);
        assert!(ledger.proxy_serves(&BTreeSet::new()));
        assert!(!ledger.proxy_serves(&BTreeSet::from([(service("web"), 61000)])));
        let resumed = assign(&ledger, &["web"], &BTreeSet::new());
        assert!(resumed.listeners.is_empty());
        assert_eq!(resumed.waiting, [service("web")]);
        assert!(resumed.unserved.is_empty(), "nothing is wrong with it");

        took(&mut ledger, resumed);
        ledger.rules_took(RulesReach::default());
        assert_eq!(
            ports(&assign(&ledger, &["web"], &BTreeSet::new())),
            BTreeMap::from([("web".to_owned(), 61000)])
        );
    }

    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // Where the record does not parse, the listeners the rules in force send a
    // service's traffic to are not known at all, and those rules stand in the
    // kernel. Any port of the range may be one of them, so an ingress claiming
    // one waits for rules of this run's own; a port outside the range is
    // nothing the rules could be sending a service to.
    #[test]
    fn a_claim_in_the_listener_range_waits_while_what_the_rules_reach_is_unknown() {
        let mut ledger = Ledger::resumed(None, Some(&[]));
        assert!(!ledger.reach_established());
        let claimed = BTreeSet::from([443, 61000]);
        assert_eq!(
            assign(&ledger, &["web"], &claimed).held_back,
            BTreeSet::from([61000])
        );

        // The rules of this run's own establish the reach, and the claim is
        // served from then on.
        ledger.rules_took(RulesReach::default());
        assert!(ledger.reach_established());
        assert!(assign(&ledger, &["web"], &claimed).held_back.is_empty());
    }

    // spec: INFRA#what-the-proxy-serves
    // A proxy replaced part-way through a run serves what it was given, and
    // the rules in force are untouched by its replacement.
    #[test]
    fn a_proxy_replaced_part_way_through_a_run_serves_what_it_was_given() {
        let mut ledger = started();
        let first = assign(&ledger, &["web"], &BTreeSet::new());
        let reach = reaching(&first);
        let listeners = first.listeners.clone();
        took(&mut ledger, first);
        ledger.rules_took(reach.clone());
        assert!(ledger.proxy_serves(&reach.listeners));

        ledger.proxy_restarted(&[]);
        assert!(
            !ledger.proxy_serves(&reach.listeners),
            "the new proxy was given nothing"
        );
        assert_eq!(
            ports(&assign(&ledger, &["web"], &BTreeSet::new())),
            BTreeMap::from([("web".to_owned(), 61000)]),
            "the rules in force still send the service there, so it is served there"
        );

        ledger.proxy_restarted(&listeners);
        assert!(ledger.proxy_serves(&reach.listeners));
    }

    // spec: INFRA#what-the-proxy-serves
    #[test]
    fn a_listener_the_proxy_has_not_taken_is_not_served() {
        let mut ledger = started();
        let first = assign(&ledger, &["web"], &BTreeSet::new());
        assert!(!ledger.proxy_serves(&reaching(&first).listeners));
        assert!(ledger.proxy_serves(&BTreeSet::new()));
        took(&mut ledger, first);
        let moved = assign(&ledger, &["web"], &BTreeSet::from([61000]));
        assert!(
            !ledger.proxy_serves(&reaching(&moved).listeners),
            "at its new port"
        );
    }

    // spec: INFRA#what-the-proxy-serves
    // What the proxy took is unrecorded until the record is written, and stays
    // unrecorded over a tick whose apply fails or is withheld.
    #[test]
    fn what_the_proxy_took_stays_unrecorded_until_it_is_written() {
        let mut ledger = started();
        assert!(ledger.is_recorded());
        let first = assign(&ledger, &["web"], &BTreeSet::new());
        ledger.proxy_took(&config(first.listeners.clone()), &first.ports);
        assert!(!ledger.is_recorded());
        ledger.configuration_recorded();
        assert!(ledger.is_recorded());
    }
}
