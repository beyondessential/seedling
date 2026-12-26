//! What runs beneath the apps on a host.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// Result of `/infra/status`.
// spec: STS#infrastructure-status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfraStatus {
    pub proxy: Component,
    pub resolver: Component,
    pub nat64: Component,
    pub daemon: Component,
    pub web: Component,
    pub mesh: Component,
}

/// One component of a host's infrastructure. A member that cannot be
/// determined is `None`.
// spec: STS#infrastructure-status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    pub state: Option<ComponentState>,
    pub software: String,
    pub version: Option<String>,
    pub image: Option<String>,
    pub instances: Option<Vec<Instance>>,
}

// spec: STS#infrastructure-status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentState {
    Running,
    Upgrading,
    Stopped,
    Inactive,
    Disconnected,
}

impl ComponentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Upgrading => "upgrading",
            Self::Stopped => "stopped",
            Self::Inactive => "inactive",
            Self::Disconnected => "disconnected",
        }
    }
}

/// One running instance of a component.
// spec: STS#infrastructure-status
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    pub name: Option<String>,
    pub serving: Option<bool>,
    pub version: Option<String>,
    pub image: Option<String>,
    pub started_at: Option<Timestamp>,
    /// The file names of the libraries it uses that have been replaced since it
    /// started, which only the mesh process tells.
    #[serde(default)]
    pub replaced_libraries: Option<Vec<String>>,
}

/// Parameters of `/server/web-listeners`.
// spec: STS#web-interface-listeners
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebListenersParams {
    pub addresses: Vec<String>,
    pub version: String,
    pub started_at: Timestamp,
}
