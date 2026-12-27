//! What the site ingresses say that bears on certificates: which hostnames they
//! declare, what they pin them to, and which of them are tailnet names.

use seedling_protocol::names::SiteIngressName;

use super::{chain::Strategy, state::is_caddy_internal, store};
use crate::runtime::{
    db::Db,
    site_ingresses::{DiscoveryProvider, TlsProvider},
};

/// One site ingress, as far as certificates and DNS names care.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteTls {
    pub name: SiteIngressName,
    /// In lower case, as every site ingress's hostname is stored.
    pub hostname: String,
    pub mode: TlsProvider,
    pub stale: bool,
    /// Maintained by the Tailscale discovery provider, so its hostname is a
    /// tailnet name.
    // spec: TLS#tailnet-name
    pub tailnet: bool,
    /// Has any attachment.
    pub attached: bool,
    /// Has an `http` attachment.
    pub http: bool,
}

impl SiteTls {
    /// Whether the site ingress makes its hostname a managed one.
    // spec: TLS#managed-hostname
    pub fn declares(&self) -> bool {
        self.http && self.mode != TlsProvider::None && !self.stale
    }

    /// The strategy the site ingress pins its hostname to now, if any.
    // spec: TLS#conflicting-pins
    pub fn pins(&self) -> Option<Strategy> {
        self.mode.strategy().filter(|_| self.declares())
    }
}

/// Every site ingress, by name.
pub fn list(db: &Db) -> rusqlite::Result<Vec<SiteTls>> {
    let mut stmt = db.conn.prepare_cached(
        "SELECT name, hostname, tls_provider, stale, discovered_provider,
                EXISTS (SELECT 1 FROM site_ingress_attachments AS a
                         WHERE a.site_ingress = i.name),
                EXISTS (SELECT 1 FROM site_ingress_attachments AS a
                         WHERE a.site_ingress = i.name AND a.protocol = 'http')
         FROM site_ingresses AS i
         ORDER BY name",
    )?;
    stmt.query_map([], |row| {
        let provider: Option<DiscoveryProvider> = row.get(4)?;
        Ok(SiteTls {
            name: row.get(0)?,
            hostname: row.get(1)?,
            mode: row.get(2)?,
            stale: row.get(3)?,
            tailnet: provider == Some(DiscoveryProvider::Tailscale),
            attached: row.get(5)?,
            http: row.get(6)?,
        })
    })?
    .collect()
}

/// Why a hostname cannot be pinned to a strategy.
// spec: TLS#conflicting-pins
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinRefused {
    InternalName {
        hostname: String,
    },
    TailnetName {
        hostname: String,
    },
    Policy {
        hostname: String,
        strategy: Strategy,
    },
    SiteIngress {
        name: SiteIngressName,
        hostname: String,
        strategy: Strategy,
    },
}

impl std::fmt::Display for PinRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InternalName { hostname } => write!(
                f,
                "{hostname} is an internal name, which only the internal CA can certify"
            ),
            Self::TailnetName { hostname } => write!(
                f,
                "{hostname} is a tailnet name, which takes its certificate from Tailscale"
            ),
            Self::Policy { hostname, strategy } => {
                write!(f, "the policy for {hostname} pins it to {strategy}")
            }
            Self::SiteIngress {
                name,
                hostname,
                strategy,
            } => write!(
                f,
                "site ingress {:?} pins {hostname} to {strategy}",
                name.as_str()
            ),
        }
    }
}

/// Why a policy binding `pattern` to `strategy` is refused, if it is.
///
/// Only an exact policy can conflict: a wildcard one gives way to a choice made
/// for the hostname itself.
// spec: TLS#policies
// spec: TLS#conflicting-pins
pub fn policy_refused(
    db: &Db,
    pattern: &str,
    strategy: Strategy,
) -> rusqlite::Result<Option<PinRefused>> {
    if pattern.contains('*') {
        return Ok(None);
    }
    let hostname = pattern.to_ascii_lowercase();
    let sites = list(db)?;
    if sites.iter().any(|s| s.tailnet && s.hostname == hostname) {
        return Ok(Some(PinRefused::TailnetName { hostname }));
    }
    if strategy != Strategy::Internal && is_caddy_internal(&hostname) {
        return Ok(Some(PinRefused::InternalName { hostname }));
    }
    Ok(site_conflict(&sites, None, &hostname, strategy))
}

/// Why a site ingress with `hostname` is refused `mode`, if it is.
// spec: SITE#tls-provisioning-modes
// spec: TLS#conflicting-pins
pub fn mode_refused(
    db: &Db,
    name: &SiteIngressName,
    hostname: &str,
    mode: TlsProvider,
) -> rusqlite::Result<Option<PinRefused>> {
    let Some(strategy) = mode.strategy() else {
        return Ok(None);
    };
    let hostname = hostname.to_ascii_lowercase();
    if strategy != Strategy::Internal && is_caddy_internal(&hostname) {
        return Ok(Some(PinRefused::InternalName { hostname }));
    }
    if let Some(policy) = store::get_policy(db, &hostname)?
        && policy.strategy != strategy
    {
        return Ok(Some(PinRefused::Policy {
            hostname,
            strategy: policy.strategy,
        }));
    }
    Ok(site_conflict(&list(db)?, Some(name), &hostname, strategy))
}

/// A site ingress, other than `except`, whose mode pins `hostname` to something
/// other than `strategy`. One that declares nothing yet counts, so attaching to
/// it later brings no conflict about.
fn site_conflict(
    sites: &[SiteTls],
    except: Option<&SiteIngressName>,
    hostname: &str,
    strategy: Strategy,
) -> Option<PinRefused> {
    sites
        .iter()
        .filter(|s| s.hostname == hostname && Some(&s.name) != except)
        .find_map(|s| {
            let held = s.mode.strategy().filter(|held| *held != strategy)?;
            Some(PinRefused::SiteIngress {
                name: s.name.clone(),
                hostname: hostname.to_owned(),
                strategy: held,
            })
        })
}

#[cfg(test)]
mod tests;
