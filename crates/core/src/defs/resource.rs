use std::sync::Arc;

use rhai::{Dynamic, EvalAltResult, Map};
use serde::{Deserialize, Serialize};

use super::{
    deployment::Deployment,
    ingress::Ingress,
    job::Job,
    postgres::PostgresDatabase,
    service::{ExternalService, Service},
    volume::{ExternalVolume, Volume},
};

pub type ResourceName = Arc<String>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceId {
    pub kind: ResourceKind,
    pub name: ResourceName,
}

/// A resource type.
///
/// Each variant's discriminant is recorded in the database and built into the
/// addresses derived for its instances, so a variant's value never changes
/// and a new variant takes a value none has had.
// spec: CONST#resourcetype
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ResourceKind {
    Parameter = 0,
    Service = 1,
    Ingress = 2,
    Deployment = 3,
    Job = 4,
    Volume = 5,
    ExternalVolume = 6,
    ExternalService = 7,
    Action = 8,
    PostgresDatabase = 9,
}

impl ResourceKind {
    /// Every resource type.
    const ALL: [Self; 10] = [
        Self::Parameter,
        Self::Service,
        Self::Ingress,
        Self::Deployment,
        Self::Job,
        Self::Volume,
        Self::ExternalVolume,
        Self::ExternalService,
        Self::Action,
        Self::PostgresDatabase,
    ];

    /// The name a message uses for this resource type on the wire, and the
    /// journal and unit descriptions use alongside it.
    // spec: WIRE#resource-type-names
    pub fn type_name(self) -> &'static str {
        match self {
            Self::Parameter => "parameter",
            Self::Service => "service",
            Self::Ingress => "ingress",
            Self::Deployment => "deployment",
            Self::Job => "job",
            Self::Volume => "volume",
            Self::ExternalVolume => "external_volume",
            Self::ExternalService => "external_service",
            Self::Action => "action",
            Self::PostgresDatabase => "postgres_database",
        }
    }

    /// The resource type a wire name stands for.
    // spec: WIRE#resource-type-names
    pub fn from_type_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.type_name() == name)
    }

    /// The resource type `discriminant` stands for, as `self as u8` gives it.
    ///
    /// Records outside the process hold the discriminant, so a value no
    /// variant has is a record this build cannot read rather than one to
    /// guess at.
    pub fn from_discriminant(discriminant: u8) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| *kind as u8 == discriminant)
    }

    pub fn rhai_constant() -> Map {
        let mut map = Map::new();
        map.insert("Parameter".into(), Dynamic::from(Self::Parameter));
        map.insert("Service".into(), Dynamic::from(Self::Service));
        map.insert("Ingress".into(), Dynamic::from(Self::Ingress));
        map.insert("Deployment".into(), Dynamic::from(Self::Deployment));
        map.insert("Job".into(), Dynamic::from(Self::Job));
        map.insert("Volume".into(), Dynamic::from(Self::Volume));
        map.insert("ExternalVolume".into(), Dynamic::from(Self::ExternalVolume));
        map.insert(
            "ExternalService".into(),
            Dynamic::from(Self::ExternalService),
        );
        // spec: CONST#resourcetype
        // Action remains exposed for action-log identity records and so
        // that scripts surviving from the actions-as-resources era still
        // parse, but Actions are no longer enumerated by AppBag, so any
        // `app.select(#{ types: [ResourceType.Action] })` returns an
        // empty collection. Action invocation goes through Action.call.
        map.insert("Action".into(), Dynamic::from(Self::Action));
        // spec: CONST#resourcetype
        map.insert(
            "PostgresDatabase".into(),
            Dynamic::from(Self::PostgresDatabase),
        );
        map
    }
}

// spec: BSL#resource
#[derive(Debug, Clone)]
pub enum Resource {
    Service(Service),
    Ingress(Ingress),
    Deployment(Deployment),
    Job(Job),
    Volume(Volume),
    ExternalVolume(ExternalVolume),
    ExternalService(ExternalService),
    PostgresDatabase(PostgresDatabase),
}

impl Resource {
    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::Service(_) => ResourceKind::Service,
            Self::Ingress(_) => ResourceKind::Ingress,
            Self::Deployment(_) => ResourceKind::Deployment,
            Self::Job(_) => ResourceKind::Job,
            Self::Volume(_) => ResourceKind::Volume,
            Self::ExternalVolume(_) => ResourceKind::ExternalVolume,
            Self::ExternalService(_) => ResourceKind::ExternalService,
            Self::PostgresDatabase(_) => ResourceKind::PostgresDatabase,
        }
    }

    pub fn name(&self) -> &ResourceName {
        match self {
            Self::Service(s) => &s.name,
            Self::Ingress(i) => &i.name,
            Self::Deployment(d) => &d.name,
            Self::Job(j) => &j.name,
            Self::Volume(v) => v
                .name
                .as_ref()
                .expect("volumes stored in AppDef always have a name"),
            Self::ExternalVolume(v) => &v.name,
            Self::ExternalService(s) => &s.name,
            Self::PostgresDatabase(db) => &db.name,
        }
    }

    // spec: BSL#descriptions
    pub fn description(&self) -> Option<String> {
        match self {
            Self::Service(s) => s.def.lock().description.clone(),
            Self::Ingress(i) => i.def.lock().description.clone(),
            Self::Deployment(d) => d.def.lock().description.clone(),
            Self::Job(j) => j.def.lock().description.clone(),
            Self::Volume(v) => v.def.lock().description.clone(),
            Self::ExternalVolume(v) => v.def.lock().description.clone(),
            Self::ExternalService(s) => s.def.lock().description.clone(),
            Self::PostgresDatabase(db) => db.def.lock().description.clone(),
        }
    }

    /// The Canopy type the resource declares, or `None` where it belongs to
    /// the app's own Canopy application.
    // spec: APP#resource-canopy-types
    pub fn canopy_type(&self) -> Option<String> {
        match self {
            Self::Service(s) => s.def.lock().canopy_type.clone(),
            Self::Ingress(i) => i.def.lock().canopy_type.clone(),
            Self::Deployment(d) => d.def.lock().canopy_type.clone(),
            Self::Job(j) => j.def.lock().canopy_type.clone(),
            Self::Volume(v) => v.def.lock().canopy_type.clone(),
            Self::ExternalVolume(v) => v.def.lock().canopy_type.clone(),
            Self::ExternalService(s) => s.def.lock().canopy_type.clone(),
            // spec: PGDB#builder-methods
            // A Postgres database belongs to its app's own Canopy
            // application, and offers no `canopy_type` to declare otherwise.
            Self::PostgresDatabase(_) => None,
        }
    }

    /// Declare `canopy_type` on the resource, as its own `canopy_type` does.
    // spec: APP#resource-canopy-types
    pub(super) fn declare_canopy_type(&self, canopy_type: &str) {
        let declared = Some(canopy_type.to_owned());
        match self {
            Self::Service(s) => s.def.lock().canopy_type = declared,
            Self::Ingress(i) => i.def.lock().canopy_type = declared,
            Self::Deployment(d) => d.def.lock().canopy_type = declared,
            Self::Job(j) => j.def.lock().canopy_type = declared,
            Self::Volume(v) => v.def.lock().canopy_type = declared,
            Self::ExternalVolume(v) => v.def.lock().canopy_type = declared,
            Self::ExternalService(s) => s.def.lock().canopy_type = declared,
            // spec: PGDB#builder-methods
            Self::PostgresDatabase(_) => {}
        }
    }

    /// The resource a script value of `kind` stands for, or `None` where it is
    /// not one, or `kind` is not a resource's.
    pub(super) fn from_dynamic(kind: ResourceKind, value: Dynamic) -> Option<Self> {
        match kind {
            ResourceKind::Service => value.try_cast().map(Self::Service),
            ResourceKind::Ingress => value.try_cast().map(Self::Ingress),
            ResourceKind::Deployment => value.try_cast().map(Self::Deployment),
            ResourceKind::Job => value.try_cast().map(Self::Job),
            ResourceKind::Volume => value.try_cast().map(Self::Volume),
            ResourceKind::ExternalVolume => value.try_cast().map(Self::ExternalVolume),
            ResourceKind::ExternalService => value.try_cast().map(Self::ExternalService),
            ResourceKind::PostgresDatabase => value.try_cast().map(Self::PostgresDatabase),
            ResourceKind::Parameter | ResourceKind::Action => None,
        }
    }

    pub fn to_dynamic(&self) -> Dynamic {
        match self {
            Self::Service(s) => Dynamic::from(s.clone()),
            Self::Ingress(i) => Dynamic::from(i.clone()),
            Self::Deployment(d) => Dynamic::from(d.clone()),
            Self::Job(j) => Dynamic::from(j.clone()),
            Self::Volume(v) => Dynamic::from(v.clone()),
            Self::ExternalVolume(v) => Dynamic::from(v.clone()),
            Self::ExternalService(s) => Dynamic::from(s.clone()),
            Self::PostgresDatabase(db) => Dynamic::from(db.clone()),
        }
    }
}

/// The Canopy type a call of a resource's `canopy_type` names, or the throw
/// for a call in the action context or a type the rules refuse.
// spec: APP#resource-canopy-types
pub(super) fn declare_canopy_type(value: Dynamic) -> Result<String, Box<EvalAltResult>> {
    super::app::ensure_not_in_action_closure("canopy_type")?;
    super::app::take_canopy_type(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: WIRE#resource-type-names
    #[test]
    fn type_names_are_the_wire_names_and_read_back() {
        let named = [
            (ResourceKind::Deployment, "deployment"),
            (ResourceKind::Job, "job"),
            (ResourceKind::Service, "service"),
            (ResourceKind::Ingress, "ingress"),
            (ResourceKind::Volume, "volume"),
            (ResourceKind::ExternalVolume, "external_volume"),
            (ResourceKind::ExternalService, "external_service"),
            (ResourceKind::PostgresDatabase, "postgres_database"),
        ];
        for (kind, name) in named {
            assert_eq!(kind.type_name(), name);
            assert_eq!(ResourceKind::from_type_name(name), Some(kind));
        }
        assert_eq!(ResourceKind::from_type_name("ExternalVolume"), None);
        assert_eq!(ResourceKind::from_type_name("externalvolume"), None);
    }
}
