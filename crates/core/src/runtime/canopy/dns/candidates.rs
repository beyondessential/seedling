//! The hostnames the runtime publishes through Canopy, worked out afresh from
//! every app and site ingress.

use std::collections::{BTreeMap, BTreeSet};

use seedling_protocol::names::{AppName, SiteIngressName};

use crate::{
    defs::resource::Resource,
    runtime::{
        apps::{AppPhase, AppRegistry},
        tls::{site::SiteTls, state::is_caddy_internal},
    },
};

/// What makes a hostname a candidate: apps, with their Canopy types, and site
/// ingresses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Candidate {
    pub apps: BTreeMap<AppName, String>,
    pub site_ingresses: BTreeSet<SiteIngressName>,
}

impl Candidate {
    /// The application type a registration carries: the one the apps share,
    /// when they share exactly one. A site ingress has none to add.
    // spec: CDNS#requests
    pub fn app_type(&self) -> Option<&str> {
        let types: BTreeSet<&str> = self.apps.values().map(String::as_str).collect();
        match types.len() {
            1 => types.into_iter().next(),
            _ => None,
        }
    }
}

/// The candidates, as far as the apps and site ingresses could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidates {
    pub known: BTreeMap<String, Candidate>,
    /// Whether everything that could declare a hostname was read, so one absent
    /// from `known` is definitely not a candidate.
    // spec: CDNS#withdrawing
    pub complete: bool,
}

/// Work out the candidates from the apps loaded in `registry`, given every app
/// that is `registered`, and the site ingresses, each `None` when it could not
/// be read.
///
/// An app that is registered and missing from the registry had its definition
/// fail to load, and an app whose script threw declares only what ran before
/// it: neither says what it declares, so the hostnames it may declare are
/// unknown rather than none.
// spec: CDNS#candidate
// spec: CDNS#withdrawing
pub fn candidates(
    registry: &AppRegistry,
    registered: Option<&[String]>,
    sites: Option<&[SiteTls]>,
) -> Candidates {
    // Any hostname an app declares may be a tailnet name, which is no
    // candidate, so without the site ingresses none is known to be one.
    let Some(sites) = sites else {
        return Candidates {
            known: BTreeMap::new(),
            complete: false,
        };
    };
    // spec: TLS#internal-name
    // spec: TLS#tailnet-name
    let publishable = |hostname: &str| {
        !hostname.is_empty()
            && !is_caddy_internal(hostname)
            && !sites.iter().any(|s| s.tailnet && s.hostname == hostname)
    };
    let mut out = Candidates {
        known: BTreeMap::new(),
        complete: registered.is_some_and(|names| names.iter().all(|n| registry.get(n).is_some())),
    };
    for entry in registry.iter() {
        if *entry.phase.lock() == AppPhase::NotInstalled {
            continue;
        }
        if entry.script_error.is_some() {
            out.complete = false;
            continue;
        }
        let def = entry.app.def.load();
        // spec: CNR#relying-on-canopy
        let Some(app_type) = def.canopy_type.as_ref() else {
            continue;
        };
        for resource in def.resources.values() {
            let Resource::Ingress(ingress) = resource else {
                continue;
            };
            let hostname = ingress.def.lock().hostname.to_ascii_lowercase();
            if publishable(&hostname) {
                out.known
                    .entry(hostname)
                    .or_default()
                    .apps
                    .insert(entry.name.clone(), app_type.clone());
            }
        }
    }
    for site in sites {
        if site.attached && publishable(&site.hostname) {
            out.known
                .entry(site.hostname.clone())
                .or_default()
                .site_ingresses
                .insert(site.name.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::site_ingresses::TlsProvider;

    fn candidate(apps: &[(&str, &str)]) -> Candidate {
        Candidate {
            apps: apps
                .iter()
                .map(|(a, t)| (AppName::new_unchecked(*a), (*t).to_owned()))
                .collect(),
            site_ingresses: BTreeSet::new(),
        }
    }

    #[test]
    fn a_type_is_named_only_when_the_apps_share_exactly_one() {
        assert_eq!(candidate(&[("a", "tamanu")]).app_type(), Some("tamanu"));
        assert_eq!(
            candidate(&[("a", "tamanu"), ("b", "tamanu")]).app_type(),
            Some("tamanu")
        );
        assert_eq!(
            candidate(&[("a", "tamanu"), ("b", "tupaia")]).app_type(),
            None
        );
    }

    // spec: CDNS#requests
    #[test]
    fn a_site_ingress_does_not_count_towards_the_type() {
        let front = SiteIngressName::new("front").unwrap();
        let mut shared = candidate(&[("a", "tamanu")]);
        shared.site_ingresses.insert(front.clone());
        assert_eq!(shared.app_type(), Some("tamanu"));
        let mut alone = candidate(&[]);
        alone.site_ingresses.insert(front);
        assert_eq!(alone.app_type(), None);
    }

    fn site(name: &str, hostname: &str) -> SiteTls {
        SiteTls {
            name: SiteIngressName::new(name).unwrap(),
            hostname: hostname.to_owned(),
            mode: TlsProvider::Auto,
            stale: false,
            tailnet: false,
            attached: true,
            http: true,
        }
    }

    // spec: CDNS#candidate
    #[test]
    fn a_site_ingress_with_an_attachment_makes_its_hostname_a_candidate() {
        let sites = [
            SiteTls {
                mode: TlsProvider::None,
                http: false,
                ..site("plain", "db.example.com")
            },
            SiteTls {
                attached: false,
                http: false,
                ..site("bare", "bare.example.com")
            },
            site("lan", "shop.internal"),
            SiteTls {
                tailnet: true,
                mode: TlsProvider::Tailscale,
                ..site("tailscale", "host.tail1234.ts.net")
            },
            site("one", "shared.example.com"),
            site("two", "shared.example.com"),
        ];
        let found = candidates(&AppRegistry::default(), Some(&[]), Some(&sites));
        assert!(found.complete);
        let names: Vec<(&str, Vec<&str>)> = found
            .known
            .iter()
            .map(|(host, c)| {
                let by = c.site_ingresses.iter().map(|n| n.as_str()).collect();
                (host.as_str(), by)
            })
            .collect();
        assert_eq!(
            names,
            [
                ("db.example.com", vec!["plain"]),
                ("shared.example.com", vec!["one", "two"]),
            ]
        );
    }

    // spec: CDNS#withdrawing
    #[test]
    fn nothing_is_known_while_the_site_ingresses_cannot_be_read() {
        let found = candidates(&AppRegistry::default(), Some(&[]), None);
        assert!(found.known.is_empty());
        assert!(!found.complete);
    }
}
