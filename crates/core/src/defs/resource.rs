use std::sync::Arc;

use rhai::{Dynamic, Map};
use serde::{Deserialize, Serialize};

use super::{
    deployment::Deployment,
    ingress::Ingress,
    job::Job,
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
}

impl ResourceKind {
    /// Every resource type.
    const ALL: [Self; 9] = [
        Self::Parameter,
        Self::Service,
        Self::Ingress,
        Self::Deployment,
        Self::Job,
        Self::Volume,
        Self::ExternalVolume,
        Self::ExternalService,
        Self::Action,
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
        }
    }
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
        ];
        for (kind, name) in named {
            assert_eq!(kind.type_name(), name);
            assert_eq!(ResourceKind::from_type_name(name), Some(kind));
        }
        assert_eq!(ResourceKind::from_type_name("ExternalVolume"), None);
        assert_eq!(ResourceKind::from_type_name("externalvolume"), None);
    }
}
