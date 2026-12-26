//! What the runtime backs up: its own state, and the volumes apps declare.

use std::fmt;

use bestool_canopy::schema::BackupSourceRef;
use seedling_protocol::{backups::Source, names::AppName};

use super::BACKUP_FAILED;
use crate::runtime::{canopy::seedling_app, faults::FaultKey};

/// The type of the backups of Postgres clusters, which no app declares.
// spec: BKP#backup-sources
pub const POSTGRES_TYPE: &str = "postgres";

// spec: BKP#own-backup-type
/// A backup type the runtime registers for its own state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OwnType {
    /// The host's configuration.
    Config,
    /// The audit log and the journal logs.
    Logs,
}

impl OwnType {
    /// Every own type, ordered by name.
    pub const ALL: [Self; 2] = [Self::Config, Self::Logs];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Config => "seedling-config",
            Self::Logs => "seedling-logs",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == name)
    }
}

// spec: BKP#backup-sources
/// A backup type and what it is a backup of, which Canopy schedules and the
/// runtime runs one run at a time.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BackupSource {
    Own(OwnType),
    /// A backup an app declares of its volumes.
    App {
        app: AppName,
        backup_type: String,
    },
}

impl BackupSource {
    pub fn backup_type(&self) -> &str {
        match self {
            Self::Own(ty) => ty.as_str(),
            Self::App { backup_type, .. } => backup_type,
        }
    }

    /// What tells the source from others of its type, for one that is not the
    /// only one of its type on the host.
    pub fn instance(&self) -> Option<&str> {
        match self {
            Self::Own(_) => None,
            Self::App { app, .. } => Some(app.as_str()),
        }
    }

    // spec: BKP#backup-sources
    /// Whether `named` is this source as Canopy names it, by its type and
    /// instance alike.
    pub fn is_named_by(&self, named: &BackupSourceRef) -> bool {
        named.type_ == self.backup_type() && named.instance.as_deref() == self.instance()
    }

    /// The source as Canopy names it.
    pub fn to_ref(&self) -> BackupSourceRef {
        BackupSourceRef::builder()
            .type_(self.backup_type().to_owned())
            .maybe_instance(self.instance().map(str::to_owned))
            .build()
    }

    // spec: BKPM#status
    /// The source as the status names it.
    pub(super) fn to_status(&self) -> Source {
        Source {
            backup_type: self.backup_type().to_owned(),
            instance: self.instance().map(str::to_owned),
        }
    }

    // spec: BKP#failure-fault
    /// The key of the fault held while the source's latest run has failed.
    pub fn fault_key(&self) -> FaultKey {
        match self {
            Self::Own(ty) => FaultKey::new(&seedling_app(), BACKUP_FAILED, ty.as_str()),
            Self::App { app, backup_type } => {
                FaultKey::new(app, BACKUP_FAILED, backup_type.as_str())
            }
        }
    }
}

impl From<OwnType> for BackupSource {
    fn from(ty: OwnType) -> Self {
        Self::Own(ty)
    }
}

impl fmt::Display for BackupSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Own(ty) => f.write_str(ty.as_str()),
            Self::App { app, backup_type } => write!(f, "{backup_type} of {app}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: BKP#backup-sources
    #[test]
    fn a_source_is_named_by_its_type_and_instance_together() {
        let named = |backup_type: &str, instance: Option<&str>| {
            BackupSourceRef::builder()
                .type_(backup_type.to_owned())
                .maybe_instance(instance.map(str::to_owned))
                .build()
        };
        let logs = BackupSource::Own(OwnType::Logs);
        assert!(logs.is_named_by(&logs.to_ref()));
        assert!(!logs.is_named_by(&named("seedling-logs", Some("clinic"))));
        assert!(!logs.is_named_by(&named("seedling-config", None)));

        let media = BackupSource::App {
            app: AppName::new_unchecked("clinic"),
            backup_type: "media".to_owned(),
        };
        assert!(media.is_named_by(&media.to_ref()));
        assert!(!media.is_named_by(&named("media", None)));
        assert!(!media.is_named_by(&named("media", Some("lab"))));
        assert!(!media.is_named_by(&named(POSTGRES_TYPE, Some("clinic"))));
    }
}
