//! Params and results of the methods for services between nodes, and for the
//! log of connections to them.

use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::NodeSummary;
use crate::names::ServiceRef;

// spec: MSHM#exposed-service-objects
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which nodes can use an exposed service.
// spec: MSHM#exposed-service-objects
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    All,
    Hosts,
    #[default]
    Nodes,
}

impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Hosts => "hosts",
            Self::Nodes => "nodes",
        }
    }
}

/// An entry of `/mesh/services/list`.
// spec: MSHM#listing-exposed-services
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposedService {
    pub name: String,
    pub port: u16,
    pub protocol: Protocol,
    pub tags: Vec<String>,
    pub target: ServiceRef,
    pub target_port: u16,
    pub access: Access,
    pub nodes: Vec<NodeSummary>,
    pub compression: Option<bool>,
    pub target_missing: bool,
}

// spec: MSHM#exposing-a-service
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposeParams {
    pub name: String,
    pub port: u16,
    pub protocol: Protocol,
    pub target: ServiceRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub access: Access,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<bool>,
}

// spec: MSHM#changing-an-exposed-service
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeServiceParams {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ServiceRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<bool>,
}

// spec: MSHM#stopping-exposing-a-service
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnexposeParams {
    pub name: String,
}

// spec: MSHM#stopping-exposing-a-service
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnexposeResult {
    pub closed: usize,
}

// spec: MSHM#services-a-peer-offers
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedParams {
    pub node: String,
}

/// Result of `/mesh/services/offered`.
// spec: MSHM#services-a-peer-offers
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedResult {
    pub services: Vec<OfferedService>,
    /// How many more the node offers.
    // spec: MSHM#long-lists
    pub unlisted: usize,
}

/// An entry of `/mesh/services/offered`.
// spec: MSHM#services-a-peer-offers
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedService {
    pub name: String,
    pub port: u16,
    pub protocol: Protocol,
    pub tags: Vec<String>,
}

// spec: MSHM#finding-services
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<Protocol>,
    /// Whether to ask device nodes as well as host nodes.
    #[serde(default)]
    pub devices: bool,
}

// spec: MSHM#finding-services
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundService {
    pub node: NodeSummary,
    #[serde(flatten)]
    pub service: OfferedService,
}

// spec: MSHM#finding-services
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindResult {
    pub services: Vec<FoundService>,
    /// The nodes that could have such services all the same.
    pub not_asked: Vec<NodeSummary>,
    // spec: MSHM#long-lists
    pub not_asked_unlisted: usize,
    pub devices: bool,
}

// spec: MSHM#listing-connections
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// To a service this host exposes.
    In,
    Out,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }
}

// spec: MSHM#listing-connections
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Open,
    Closed,
    Lost,
    Refused,
}

impl ConnectionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Lost => "lost",
            Self::Refused => "refused",
        }
    }
}

/// Why a connection never opened.
// spec: MSHM#listing-connections
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusedFor {
    NotOffered,
    TargetRefused,
    TargetUnreachable,
    NodeUnreachable,
    NotUnderstood,
    GivenUp,
}

impl RefusedFor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotOffered => "not_offered",
            Self::TargetRefused => "target_refused",
            Self::TargetUnreachable => "target_unreachable",
            Self::NodeUnreachable => "node_unreachable",
            Self::NotUnderstood => "not_understood",
            Self::GivenUp => "given_up",
        }
    }
}

// spec: MSHM#listing-connections
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ConnectionState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Timestamp>,
}

// spec: MSHM#listing-connections
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionsResult {
    /// The latest first.
    pub connections: Vec<LoggedConnection>,
    pub more: bool,
}

/// An entry of the connection log.
// spec: MSHM#listing-connections
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoggedConnection {
    pub connection_id: i64,
    pub direction: Direction,
    pub node_id: String,
    pub mesh_name: String,
    pub description: Option<String>,
    pub service: Option<String>,
    /// One above 65,535 is that of a service which nodes have of themselves.
    pub port: u32,
    pub protocol: Protocol,
    pub state: ConnectionState,
    pub reason: Option<RefusedFor>,
    pub count: u64,
    pub opened_at: Timestamp,
    pub closed_at: Option<Timestamp>,
    pub bytes_sent: Option<u64>,
    pub bytes_received: Option<u64>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // spec: MSHM#exposing-a-service
    #[test]
    fn a_service_is_exposed_to_nobody_unless_that_is_said() {
        let expose: ExposeParams = serde_json::from_value(json!({
            "name": "data", "port": 5432, "protocol": "tcp",
            "target": {"kind": "site", "name": "db-host"},
        }))
        .unwrap();
        assert_eq!(expose.access, Access::Nodes);
        assert!(expose.nodes.is_empty() && expose.compression.is_none());
        for wrong in [
            json!({"access": "everyone"}),
            json!({"protocol": "http"}),
            json!({"port": 65_536}),
        ] {
            let mut asked = serde_json::to_value(&expose).unwrap();
            let given = wrong.as_object().unwrap().clone();
            asked.as_object_mut().unwrap().extend(given);
            assert!(serde_json::from_value::<ExposeParams>(asked).is_err());
        }
    }

    // spec: MSHM#listing-connections
    #[test]
    fn what_is_written_in_words_is_as_it_goes_over_the_wire() {
        let word = |value| serde_json::to_value(value).unwrap();
        for state in [
            ConnectionState::Open,
            ConnectionState::Closed,
            ConnectionState::Lost,
            ConnectionState::Refused,
        ] {
            assert_eq!(serde_json::to_value(state).unwrap(), state.as_str());
        }
        for reason in [
            RefusedFor::NotOffered,
            RefusedFor::TargetRefused,
            RefusedFor::TargetUnreachable,
            RefusedFor::NodeUnreachable,
            RefusedFor::NotUnderstood,
            RefusedFor::GivenUp,
        ] {
            assert_eq!(word(reason), reason.as_str());
        }
    }
}
