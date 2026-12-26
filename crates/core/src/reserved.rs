//! Names Seedling grants itself inside namespaces operators also use.
//!
//! Site ingresses, external volume mappings and apps are operator-facing
//! namespaces, and the daemon takes names in each: `tailscale` for the ingress
//! the discovery provider maintains, `seedling-op-*` for the volumes bound to a
//! running operation, and the app names it keeps for its own infrastructure
//! and reporting. The ingress name is recognised later *by name*, and its
//! provider disables whatever row holds it. Nothing stopped an operator
//! creating an object with that name first.
//!
//! Two halves are needed and neither suffices alone. Reservation at creation
//! stops new collisions but cannot repair one that already exists, and does
//! not protect against a future code path that forgets to ask. So the
//! destructive consumers also match on *recorded ownership*: the Tailscale
//! provider acts only on rows whose source is its own discovery. Reservation
//! makes collisions impossible going forward; ownership checks make them
//! harmless regardless of history.

use seedling_protocol::names::{AppName, ExternalVolumeName, SiteIngressName};

use crate::runtime::backups::{OwnType, POSTGRES_TYPE};

/// External volume mapping name prefixes the daemon claims.
///
/// Operation-scoped volume bindings are named `seedling-op-` followed by the operation and a count
/// and resolved before the mapping table, so a mapping an operator made under
/// one of these names would be shadowed, or would shadow a binding.
pub const RESERVED_EXTERNAL_VOLUME_PREFIXES: &[&str] = &["seedling-op-"];

/// The prefix of the user and group names the daemon publishes ID ranges under
/// in the host's user database, an operator-shared namespace.
///
/// No operator request names a host user, so nothing is checked against it at
/// creation; the daemon removes only the records it recorded publishing, never
/// every record carrying the prefix.
// spec: LINUX#container-id-ranges
pub const ID_RANGE_RECORD_PREFIX: &str = "seedling-";

/// Site-ingress names the daemon claims.
pub const RESERVED_SITE_INGRESS_NAMES: &[&str] =
    &[crate::runtime::tailscale::TAILSCALE_INGRESS_NAME];

/// The app name the daemon keeps for its own infrastructure.
///
/// An app's workloads are placed in a resource-control group named after the
/// app, so an app with this name would have its containers share, and
/// reweight, the group holding the proxy and the resolver.
// spec: IDN#reserved-names
pub const INFRA_APP_NAME: &str = "infra";

/// App names the daemon claims.
///
/// `seedling` is the app the runtime files faults about its own reporting to
/// other systems against.
pub const RESERVED_APP_NAMES: &[&str] = &[INFRA_APP_NAME, "seedling"];

/// Backup types the runtime keeps for its own state without registering them
/// yet, besides those [`OwnType`] holds.
///
/// Canopy sets a type's schedule and retention, and reads what is in it, the
/// same way for every host, so an app's volumes must not arrive under one.
pub const RESERVED_BACKUP_TYPES: &[&str] = &["bestool-sql-audit-logs"];

/// Postgres role names the daemon keeps for itself, besides those beginning
/// [`RESERVED_POSTGRES_ROLE_PREFIXES`].
// spec: IDN#reserved-names
pub const RESERVED_POSTGRES_ROLE_NAMES: &[&str] = &["postgres", "seedling"];

/// Postgres role name prefixes PostgreSQL itself reserves.
// spec: IDN#reserved-names
pub const RESERVED_POSTGRES_ROLE_PREFIXES: &[&str] = &["pg_"];

/// Postgres database names PostgreSQL creates in every cluster.
// spec: IDN#reserved-names
pub const RESERVED_POSTGRES_DATABASE_NAMES: &[&str] = &["postgres", "template0", "template1"];

/// Whether a Postgres role name is one the runtime must not allocate.
///
/// Allocation only: a role an operator placed on a cluster under one of these
/// names is the cluster's business, not something to refuse to look at.
// spec: IDN#reserved-names
pub fn is_reserved_postgres_role(name: &str) -> bool {
    RESERVED_POSTGRES_ROLE_NAMES.contains(&name)
        || RESERVED_POSTGRES_ROLE_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Whether a Postgres database name is one the runtime must not allocate.
// spec: IDN#reserved-names
pub fn is_reserved_postgres_database(name: &str) -> bool {
    RESERVED_POSTGRES_DATABASE_NAMES.contains(&name)
}

/// A name that belongs to the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedName {
    pub name: String,
    pub reason: String,
}

impl std::fmt::Display for ReservedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is reserved: {}", self.name, self.reason)
    }
}

/// Reject an external volume mapping name the daemon claims.
///
/// Creation only — never update or delete. An operator must still be able to
/// manage out of existence an object that predates the reservation.
// spec: IDN#reserved-names
pub fn check_external_volume_name(name: &ExternalVolumeName) -> Result<(), ReservedName> {
    for prefix in RESERVED_EXTERNAL_VOLUME_PREFIXES {
        if name.as_str().starts_with(prefix) {
            return Err(ReservedName {
                name: name.as_str().to_owned(),
                reason: format!(
                    "external volume names beginning {prefix:?} belong to the volumes bound \
                     to a running operation"
                ),
            });
        }
    }
    Ok(())
}

/// Reject a backup type the daemon claims, for an app declaring a backup.
///
/// This is the one answer to whether a type is an app's: a backup source keyed
/// by an app's name is that app's backup only where this accepts its type.
// spec: BKD#declaration
pub fn check_backup_type(backup_type: &str) -> Result<(), ReservedName> {
    let reason = if backup_type == POSTGRES_TYPE {
        "it is the type of the backups of Postgres clusters"
    } else if OwnType::parse(backup_type).is_some() || RESERVED_BACKUP_TYPES.contains(&backup_type)
    {
        "it is a type of the runtime's backups of its own state"
    } else {
        return Ok(());
    };
    Err(ReservedName {
        name: backup_type.to_owned(),
        reason: reason.to_owned(),
    })
}

/// Reject a site-ingress name the daemon claims.
///
/// Creation only, for the same reason as above.
// spec: IDN#reserved-names
pub fn check_site_ingress_name(name: &SiteIngressName) -> Result<(), ReservedName> {
    if RESERVED_SITE_INGRESS_NAMES.contains(&name.as_str()) {
        return Err(ReservedName {
            name: name.as_str().to_owned(),
            reason: "this site ingress name is maintained by a discovery provider".to_owned(),
        });
    }
    Ok(())
}

/// Reject an app name the daemon claims.
///
/// Creation only, for the same reason as above: an operator whose app predates
/// the reservation must still be able to manage it out of existence.
// spec: PRIO#resource-control-groups
// spec: IDN#reserved-names
pub fn check_app_name(name: &AppName) -> Result<(), ReservedName> {
    if RESERVED_APP_NAMES.contains(&name.as_str()) {
        return Err(ReservedName {
            name: name.as_str().to_owned(),
            reason: "this app name is one the daemon keeps for its own infrastructure and \
                     reporting"
                .to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: PRIO#resource-control-groups
    #[test]
    fn the_infra_slice_app_name_is_reserved() {
        let reserved = AppName::new(INFRA_APP_NAME).unwrap();
        assert!(check_app_name(&reserved).is_err());
        let ordinary = AppName::new("infra-tools").unwrap();
        assert!(check_app_name(&ordinary).is_ok());
    }

    // spec: IDN#reserved-names
    #[test]
    fn operation_scoped_volume_names_are_reserved_for_mappings() {
        let reserved = ExternalVolumeName::new("seedling-op-abcd1234-data").unwrap();
        assert!(check_external_volume_name(&reserved).is_err());
        let ordinary = ExternalVolumeName::new("seedling-data").unwrap();
        assert!(check_external_volume_name(&ordinary).is_ok());
    }

    // spec: IDN#reserved-names
    #[test]
    fn the_reporting_app_name_is_reserved() {
        let reserved = AppName::new("seedling").unwrap();
        assert!(check_app_name(&reserved).is_err());
    }

    // spec: BKD#declaration
    #[test]
    fn a_backup_type_another_kind_of_source_holds_is_not_an_apps() {
        assert!(check_backup_type("media").is_ok());
        assert!(check_backup_type("seedling-media").is_ok());
        let own = OwnType::ALL.map(OwnType::as_str);
        for ty in own
            .iter()
            .chain(RESERVED_BACKUP_TYPES)
            .chain(&[POSTGRES_TYPE])
        {
            assert!(check_backup_type(ty).is_err(), "{ty}");
        }
    }

    // spec: IDN#reserved-names
    #[test]
    fn tailscale_ingress_name_is_reserved() {
        let reserved = SiteIngressName::new("tailscale").unwrap();
        assert!(check_site_ingress_name(&reserved).is_err());
        let ordinary = SiteIngressName::new("tailscale-manual").unwrap();
        assert!(check_site_ingress_name(&ordinary).is_ok());
    }
}
