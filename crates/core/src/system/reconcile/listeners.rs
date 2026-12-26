//! Where the proxy listens for each HTTP service, and what is known of the
//! listeners it and the translation rules last took.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
};

use crate::system::types::{HttpServiceRef, ProxyConfig, ServiceListener};

/// The ports listeners are given. They start above the range the kernel gives
/// outgoing connections from, which the proxy makes many of.
const PORTS: RangeInclusive<u16> = 61000..=65535;

/// One listener as the translation rules name it.
pub(super) type ListenerPort = (HttpServiceRef, u16);

/// What the proxy and the translation rules last took, as listeners.
#[derive(Debug, Default)]
pub(super) struct Ledger {
    /// The listeners of the configuration the proxy last took, whichever run
    /// of the daemon gave it.
    applied: Vec<ServiceListener>,
    /// The listeners the rules last applied send traffic to. `None` until this
    /// run has applied any, as those of the run before are not known.
    ruled: Option<BTreeSet<ListenerPort>>,
}

/// The listeners for one configuration.
#[derive(Debug, Default)]
pub(super) struct Assignment {
    /// Every listener the proxy is to serve: one for each service served, and
    /// those kept for the rules in force.
    pub listeners: Vec<ServiceListener>,
    /// Where each service served is to be reached now, which this tick's rules
    /// follow. A service that has just moved off a port an ingress claims has
    /// a listener at both, and only the one here is to be sent traffic.
    // spec: INFRA#service-translation
    pub ports: BTreeMap<HttpServiceRef, u16>,
    /// The services there was no port left for.
    // spec: PRX#http-service-serving
    pub unserved: Vec<HttpServiceRef>,
    /// Ports an ingress claims that a listener kept for the rules in force
    /// holds. The ingress is left out of the configuration while they do.
    // spec: PRX#http-service-serving
    pub held_back: BTreeSet<u16>,
}

impl Ledger {
    /// The ledger of a daemon that has applied nothing yet, over the listeners
    /// the one before it last gave the proxy.
    pub fn resumed(applied: Vec<ServiceListener>) -> Self {
        Self {
            applied,
            ruled: None,
        }
    }

    /// The proxy took `config`.
    pub fn proxy_took(&mut self, config: &ProxyConfig) {
        self.applied.clone_from(&config.service_listeners);
    }

    /// The host took rules sending traffic to `named`.
    pub fn rules_took(&mut self, named: BTreeSet<ListenerPort>) {
        self.ruled = Some(named);
    }

    /// Whether the proxy serves every one of `named`.
    // spec: INFRA#service-translation
    pub fn proxy_serves(&self, named: &BTreeSet<ListenerPort>) -> bool {
        named.iter().all(|(service, port)| {
            self.applied
                .iter()
                .any(|l| l.service == *service && l.port == *port)
        })
    }

    /// Give each of `wanted` a port, and keep the listeners the rules in force
    /// may still send traffic to.
    ///
    /// A service keeps the port it had. No service is served at a port in
    /// `claimed`, which ingresses are served at: one that was takes another,
    /// and the one it had is kept, and the port held back from the ingress,
    /// while the rules in force still send the service's traffic there.
    // spec: PRX#http-service-serving
    // spec: INFRA#service-translation
    pub fn assign(&self, wanted: Vec<WantedListener>, claimed: &BTreeSet<u16>) -> Assignment {
        let held: BTreeMap<&HttpServiceRef, u16> = self
            .applied
            .iter()
            .filter(|l| !claimed.contains(&l.port))
            .map(|l| (&l.service, l.port))
            .collect();
        let services: BTreeSet<&HttpServiceRef> = wanted.iter().map(|w| &w.service).collect();
        // Every listener the rules in force may still send traffic to whose
        // service is not served at it below: one of a service that is gone,
        // and one whose port an ingress has come to claim. Dropping either
        // would leave the rules sending that service's traffic to whatever
        // takes the port next, an ingress's own server among them.
        let kept: Vec<ServiceListener> = self
            .applied
            .iter()
            .filter(|l| claimed.contains(&l.port) || !services.contains(&l.service))
            .filter(|l| {
                self.ruled
                    .as_ref()
                    .is_none_or(|ruled| ruled.contains(&(l.service.clone(), l.port)))
            })
            .cloned()
            .collect();
        let held_back: BTreeSet<u16> = kept
            .iter()
            .map(|l| l.port)
            .filter(|port| claimed.contains(port))
            .collect();

        let mut taken: BTreeSet<u16> = claimed.clone();
        taken.extend(kept.iter().map(|l| l.port));
        taken.extend(wanted.iter().filter_map(|w| held.get(&w.service)));
        let mut free = PORTS.filter(|port| !taken.contains(port));

        let mut assignment = Assignment {
            listeners: kept,
            ports: BTreeMap::new(),
            unserved: Vec::new(),
            held_back,
        };
        for WantedListener {
            service,
            service_port,
            routes,
        } in wanted
        {
            match held.get(&service).copied().or_else(|| free.next()) {
                Some(port) => {
                    assignment.ports.insert(service.clone(), port);
                    assignment.listeners.push(ServiceListener {
                        service,
                        port,
                        service_port,
                        routes,
                    });
                }
                None => assignment.unserved.push(service),
            }
        }
        assignment.listeners.sort_by_key(|l| l.port);
        assignment
    }
}

/// An HTTP service to be served, before it has a port.
#[derive(Debug, Clone)]
pub(super) struct WantedListener {
    pub service: HttpServiceRef,
    pub service_port: u16,
    pub routes: Vec<crate::system::types::ProxyRoute>,
}

#[cfg(test)]
mod tests {
    use seedling_protocol::names::AppName;

    use super::*;
    use crate::defs::service::ServiceId;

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

    fn took(ledger: &mut Ledger, assignment: Assignment) {
        ledger.proxy_took(&ProxyConfig {
            service_listeners: assignment.listeners,
            ..Default::default()
        });
    }

    fn named(assignment: &Assignment) -> BTreeSet<ListenerPort> {
        assignment
            .listeners
            .iter()
            .map(|l| (l.service.clone(), l.port))
            .collect()
    }

    // spec: PRX#http-service-serving
    #[test]
    fn a_listener_keeps_its_port_and_is_never_at_an_ingress_s() {
        let mut ledger = Ledger::default();
        let claimed = BTreeSet::from([443, 61000]);
        let first = ledger.assign(wanted(&["web"]), &claimed);
        assert_eq!(ports(&first), BTreeMap::from([("web".to_owned(), 61001)]));
        took(&mut ledger, first);

        // Whatever else is declared, or freed.
        let second = ledger.assign(wanted(&["api", "web"]), &BTreeSet::new());
        assert_eq!(
            ports(&second),
            BTreeMap::from([("api".to_owned(), 61000), ("web".to_owned(), 61001)])
        );
        took(&mut ledger, second);

        // An ingress declared at its port later has the port.
        let third = ledger.assign(wanted(&["api", "web"]), &BTreeSet::from([61001]));
        assert_eq!(
            ports(&third),
            BTreeMap::from([("api".to_owned(), 61000), ("web".to_owned(), 61002)])
        );
    }

    // spec: PRX#http-service-serving
    #[test]
    fn a_service_with_no_port_left_is_unserved_and_the_rest_are_not() {
        let ledger = Ledger::default();
        let claimed: BTreeSet<u16> = (61001..=65535).collect();
        let assignment = ledger.assign(wanted(&["api", "web"]), &claimed);
        assert_eq!(
            ports(&assignment),
            BTreeMap::from([("api".to_owned(), 61000)])
        );
        assert_eq!(assignment.unserved, [service("web")]);
        assert!(
            ledger
                .assign(wanted(&["web"]), &BTreeSet::new())
                .unserved
                .is_empty()
        );
    }

    // spec: INFRA#service-translation
    #[test]
    fn a_removed_listener_stays_until_rules_without_it_are_applied() {
        let mut ledger = Ledger::default();
        let both = ledger.assign(wanted(&["api", "web"]), &BTreeSet::new());
        let rules = named(&both);
        took(&mut ledger, both);
        ledger.rules_took(rules);

        for _ in 0..2 {
            let without = ledger.assign(wanted(&["web"]), &BTreeSet::new());
            assert_eq!(ports(&without).len(), 2, "the rules in force still name it");
            took(&mut ledger, without);
        }
        ledger.rules_took(BTreeSet::from([(service("web"), 61001)]));
        let after = ledger.assign(wanted(&["web"]), &BTreeSet::new());
        assert_eq!(ports(&after), BTreeMap::from([("web".to_owned(), 61001)]));
    }

    // spec: PRX#http-service-serving
    // spec: INFRA#service-translation
    // The rules in force send the service's traffic to the port the ingress
    // has come to claim. Dropping the listener would hand that traffic to the
    // ingress's own server, which for one forwarding elsewhere is another
    // app's, so the listener stays and the ingress waits. The service takes a
    // second port at once, so that this tick's rules move to it and the next
    // tick has the claimed port to give.
    #[test]
    fn an_ingress_waits_for_the_rules_to_leave_the_listener_s_port() {
        let mut ledger = Ledger::default();
        let first = ledger.assign(wanted(&["web"]), &BTreeSet::new());
        assert_eq!(ports(&first), BTreeMap::from([("web".to_owned(), 61000)]));
        let rules = named(&first);
        took(&mut ledger, first);
        ledger.rules_took(rules);

        let claimed = BTreeSet::from([61000]);
        let moved = ledger.assign(wanted(&["web"]), &claimed);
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
        ledger.rules_took(BTreeSet::from([(service("web"), 61001)]));

        let after = ledger.assign(wanted(&["web"]), &claimed);
        assert!(after.held_back.is_empty(), "the ingress has the port now");
        assert_eq!(ports(&after), BTreeMap::from([("web".to_owned(), 61001)]));
    }

    // spec: INFRA#service-translation
    // A service that is gone keeps its listener while the rules name it, port
    // claimed or not: the claim is what makes dropping it dangerous.
    #[test]
    fn a_removed_service_s_listener_is_kept_even_where_an_ingress_claims_it() {
        let mut ledger = Ledger::default();
        let both = ledger.assign(wanted(&["api", "web"]), &BTreeSet::new());
        let rules = named(&both);
        took(&mut ledger, both);
        ledger.rules_took(rules);

        let without = ledger.assign(wanted(&["web"]), &BTreeSet::from([61000]));
        assert_eq!(
            without.listeners.iter().map(|l| l.port).collect::<Vec<_>>(),
            [61000, 61001],
            "the gone service keeps the port the rules still name"
        );
        assert_eq!(without.held_back, BTreeSet::from([61000]));
    }

    // spec: PRX#http-service-serving
    // spec: INFRA#service-translation
    #[test]
    fn a_restarted_daemon_keeps_every_listener_until_it_has_applied_rules() {
        let mut before = Ledger::default();
        let both = before.assign(wanted(&["api", "web"]), &BTreeSet::new());
        let config = ProxyConfig {
            service_listeners: both.listeners.clone(),
            ..Default::default()
        };
        before.proxy_took(&config);

        let mut ledger = Ledger::resumed(config.service_listeners.clone());
        assert!(ledger.proxy_serves(&named(&both)));
        let resumed = ledger.assign(wanted(&["web"]), &BTreeSet::new());
        assert_eq!(ports(&resumed), ports(&both));
        took(&mut ledger, resumed);
        ledger.rules_took(BTreeSet::from([(service("web"), 61001)]));
        assert_eq!(
            ports(&ledger.assign(wanted(&["web"]), &BTreeSet::new())),
            BTreeMap::from([("web".to_owned(), 61001)])
        );
    }

    // spec: INFRA#service-translation
    #[test]
    fn a_listener_the_proxy_has_not_taken_is_not_served() {
        let mut ledger = Ledger::default();
        let first = ledger.assign(wanted(&["web"]), &BTreeSet::new());
        assert!(!ledger.proxy_serves(&named(&first)));
        assert!(ledger.proxy_serves(&BTreeSet::new()));
        took(&mut ledger, first);
        let moved = ledger.assign(wanted(&["web"]), &BTreeSet::from([61000]));
        assert!(!ledger.proxy_serves(&named(&moved)), "at its new port");
    }
}
