//! The hostnames the runtime publishes through Canopy, worked out afresh from
//! every app.

use std::collections::{BTreeMap, BTreeSet};

use seedling_protocol::names::AppName;

use crate::{
    defs::resource::Resource,
    runtime::{
        apps::{AppPhase, AppRegistry},
        tls::state::is_caddy_internal,
    },
};

/// The apps that make a hostname a candidate, with their Canopy types.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Candidate {
    pub apps: BTreeMap<AppName, String>,
}

impl Candidate {
    /// The application type a registration carries: the one the apps share,
    /// when they share exactly one.
    // spec: CDNS#requests
    pub fn app_type(&self) -> Option<&str> {
        let types: BTreeSet<&str> = self.apps.values().map(String::as_str).collect();
        match types.len() {
            1 => types.into_iter().next(),
            _ => None,
        }
    }
}

/// The candidates, as far as the apps could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidates {
    pub known: BTreeMap<String, Candidate>,
    /// Whether every app was read, so a hostname absent from `known` is
    /// definitely not a candidate.
    // spec: CDNS#withdrawing
    pub complete: bool,
}

/// Work out the candidates from the apps loaded in `registry`, given every app
/// that is `registered`, or `None` when which apps are registered could not be
/// read.
///
/// An app that is registered and missing from the registry had its definition
/// fail to load, and an app whose script threw declares only what ran before
/// it: neither says what it declares, so the hostnames it may declare are
/// unknown rather than none.
// spec: CDNS#candidate
// spec: CDNS#withdrawing
pub fn candidates(registry: &AppRegistry, registered: Option<&[String]>) -> Candidates {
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
            // spec: TLS#internal-name
            if hostname.is_empty() || is_caddy_internal(&hostname) {
                continue;
            }
            out.known
                .entry(hostname)
                .or_default()
                .apps
                .insert(entry.name.clone(), app_type.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(apps: &[(&str, &str)]) -> Candidate {
        Candidate {
            apps: apps
                .iter()
                .map(|(a, t)| (AppName::new_unchecked(*a), (*t).to_owned()))
                .collect(),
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
}
