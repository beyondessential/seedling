//! What the runtime backs up: its own state, and the volumes apps declare.

use std::fmt;

use bestool_canopy::schema::BackupSourceRef;
use seedling_protocol::names::AppName;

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
/// What the type of a source says the source is, and so what keys it. Every
/// kind has a [`BackupSource`] variant, bar the one whose sources the runtime
/// does not keep yet, so adding a variant is answering one arm of each match
/// on a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// One of the runtime's own types, of which the host has the one source.
    Own(OwnType),
    /// The reserved type of the backups of Postgres clusters, each keyed by
    /// its cluster. The runtime keeps no such source yet.
    Postgres,
    /// Any other type is one an app declares, keyed by the app.
    App,
}

impl Kind {
    fn of(backup_type: &str) -> Self {
        match OwnType::parse(backup_type) {
            Some(ty) => Self::Own(ty),
            None if backup_type == POSTGRES_TYPE => Self::Postgres,
            None => Self::App,
        }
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
    /// The source of `backup_type` and `instance`, where that pair is one the
    /// runtime keeps. What the type says the source is decides how it is
    /// read; the shape of the instance never does.
    pub fn of(backup_type: &str, instance: Option<&str>) -> Option<Self> {
        match Kind::of(backup_type) {
            Kind::Own(ty) => instance.is_none().then_some(Self::Own(ty)),
            // The runtime registers no cluster source yet, so one named to it
            // is none of its own rather than an app backup of a like-named app.
            Kind::Postgres => None,
            Kind::App => Some(Self::App {
                app: AppName::new(instance?).ok()?,
                backup_type: backup_type.to_owned(),
            }),
        }
    }

    /// Whether a source of `backup_type` is an app backup, rather than one the
    /// runtime or another subsystem keeps under a type of its own.
    pub fn is_app_backup_type(backup_type: &str) -> bool {
        matches!(Kind::of(backup_type), Kind::App)
    }

    /// The source Canopy names, where it is one the runtime could register.
    /// An app backup it names may be of an app that declares none.
    pub fn named(source: &BackupSourceRef) -> Option<Self> {
        Self::of(&source.type_, source.instance.as_deref())
    }

    /// The source as Canopy names it.
    pub fn to_ref(&self) -> BackupSourceRef {
        BackupSourceRef::builder()
            .type_(self.backup_type().to_owned())
            .maybe_instance(self.instance().map(str::to_owned))
            .build()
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

    fn named(backup_type: &str, instance: Option<&str>) -> Option<BackupSource> {
        BackupSource::named(
            &BackupSourceRef::builder()
                .type_(backup_type.to_owned())
                .maybe_instance(instance.map(str::to_owned))
                .build(),
        )
    }

    // spec: BKP#backup-sources
    #[test]
    fn what_a_source_is_follows_from_its_type_and_not_from_its_instance() {
        assert_eq!(
            named("seedling-logs", None),
            Some(BackupSource::Own(OwnType::Logs))
        );
        assert_eq!(
            named("media", Some("clinic")),
            Some(BackupSource::App {
                app: AppName::new_unchecked("clinic"),
                backup_type: "media".to_owned(),
            })
        );
        // An instance that reads as an app name is no app backup where the
        // type is not an app's.
        assert_eq!(named(POSTGRES_TYPE, Some("clinic")), None);
        assert_eq!(named("seedling-logs", Some("clinic")), None);
        assert_eq!(named("media", None), None);
        assert_eq!(named("media", Some("Not An App Name")), None);
    }

    // spec: BKP#backup-sources
    #[test]
    fn a_type_another_kind_of_source_holds_is_not_an_app_backups() {
        assert!(BackupSource::is_app_backup_type("media"));
        assert!(!BackupSource::is_app_backup_type(POSTGRES_TYPE));
        for ty in OwnType::ALL {
            assert!(!BackupSource::is_app_backup_type(ty.as_str()));
        }
    }
}
