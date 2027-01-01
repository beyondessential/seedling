//! What passes between the runtime and the mesh process.
//!
//! Every method of the operator interface under `/mesh` that the mesh process
//! can answer by itself goes to it as it is, and its answer comes back the same
//! way. The methods here are the ones the two have between themselves.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::{IpAddr, SocketAddr},
};

use ipnet::IpNet;
use jiff::Timestamp;
use seedling_protocol::{
    actor::Actor,
    error::OiError,
    events::mesh::MeshChange,
    mesh::{
        NodeSummary, RelaySettings, Removal,
        services::{Access, LoggedConnection, Protocol},
    },
};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::Value;
use snafu::Snafu;
use strum::VariantNames;

/// The form of these messages. It goes up only with a change that a process of
/// the earlier form could not take, since members that one end doesn't know are
/// ignored.
// spec: MPRC#versions
pub const REVISION: u32 = 5;

/// Whether this runtime can direct a mesh process of a revision.
// spec: MPRC#versions
pub fn can_direct(revision: u32) -> bool {
    revision == REVISION
}

/// The directory of the mesh process, within the runtime's data directory.
// spec: MPRC#mesh-directory-contents
pub const DIRECTORY: &str = "mesh";
/// The socket it answers on, within that directory.
pub const SOCKET: &str = "mesh.sock";
/// The database it keeps its state in, within that directory.
pub const STATE: &str = "mesh.db";
/// The database it keeps the connection log in, within that directory.
pub const CONNECTIONS: &str = "connections.db";

/// Ask the mesh process what it is. Every version answers this one.
pub const HELLO: &str = "/process/hello";
/// Tell it what the runtime has to say, all of it each time.
pub const TELL: &str = "/process/tell";
/// Take reports, and wait for something to change.
pub const WATCH: &str = "/process/watch";

/// Take entries of the connection log that no backup holds.
// spec: MPRC#connection-log-storage
pub const CONNECTIONS_UNMARKED: &str = "/process/connections/unmarked";
/// Tell which entries of the connection log a successful backup holds.
pub const CONNECTIONS_MARK: &str = "/process/connections/mark";

/// Say which nodes an operator means.
pub const RESOLVE: &str = "/process/nodes/resolve";

/// How long the mesh process holds back its answer to [`WATCH`] while there is
/// nothing to say.
pub const WATCH_FOR: std::time::Duration = std::time::Duration::from_secs(20);

#[derive(Debug, Snafu)]
pub enum AskError {
    #[snafu(context(false), display("the mesh process does not answer: {source}"))]
    Unreachable { source: io::Error },
    #[snafu(display("the mesh process gave an answer that cannot be read: {reason}"))]
    Unreadable { reason: String },
    #[snafu(display("{}", error.message))]
    Refused { error: OiError },
}

/// A request on the control interface, in the form of a control request.
// spec: MPRC#direction
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<Actor>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
}

// spec: MPRC#versions
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub version: String,
    pub revision: u32,
    /// When this process started, which tells it from another.
    pub started_at: Timestamp,
    /// The file names of the libraries it uses that the host has replaced since
    /// then, or nothing where it cannot tell.
    #[serde(default)]
    pub replaced_libraries: Option<Vec<String>>,
}

/// Everything the runtime tells the mesh process.
// spec: MPRC#direction
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub names: Vec<String>,
    /// The further addresses given for each peer, by its node ID.
    #[serde(default)]
    pub addresses: BTreeMap<String, Vec<String>>,
    /// Whether keys are to be sealed where the host has something to seal them
    /// with.
    pub sealed: bool,
    /// Whether the runtime has a record of a mesh of one having been begun.
    // spec: MPRC#unreadable-state
    pub begun: bool,
    /// The networks of the runtime's own containers. Whichever interface has an
    /// address in one of these is excluded from the mesh.
    // spec: MPRC#excluded-interfaces
    // A process takes up what an earlier one stored, under the name it had then.
    #[serde(default, alias = "own_networks", alias = "excluded_networks")]
    pub container_networks: Vec<IpNet>,
    /// The host's own tailnet addresses. The interface that holds any of them is
    /// excluded as well.
    // spec: MPRC#excluded-interfaces
    #[serde(default)]
    pub tailnet_addresses: BTreeSet<IpAddr>,
    // spec: MRLY#relaying
    #[serde(default)]
    pub relaying: RelaySettings,
    #[serde(default)]
    pub services: Vec<ToldService>,
    #[serde(default)]
    pub links: Vec<ToldLink>,
}

/// A service to expose to the host's peers.
// spec: MPRC#direction
// spec: MSVC#exposed-services
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToldService {
    pub name: String,
    pub port: u16,
    pub protocol: Protocol,
    pub tags: Vec<String>,
    pub access: Access,
    /// The node IDs listed, where the access is by node.
    pub nodes: Vec<String>,
    pub compression: bool,
    /// Where its traffic goes, or nothing where there is nowhere for it to go.
    pub to: Vec<SocketAddr>,
    /// Whether that is outside the host, and so has no way back to a mesh
    /// address.
    pub outside: bool,
}

/// A peer's service that something on this host is linked to.
// spec: MPRC#direction
// spec: MSVC#links
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ToldLink {
    pub node: String,
    pub port: u16,
    pub protocol: Protocol,
}

/// The answer to [`TELL`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToldResult {
    /// How many connections it closed to each service, by the service's name.
    // spec: MSVC#access
    #[serde(default)]
    pub closed: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchParams {
    /// The last report that the runtime has recorded.
    // spec: MPRC#reports
    #[serde(default)]
    pub taken: Option<Taken>,
    /// The last of the discards from the connection log that the runtime has
    /// recorded, in the log that it says.
    // spec: MPRC#connection-log-storage
    #[serde(default)]
    pub discards_taken: Option<Taken>,
    /// The `seen` of the last answer, for the next to wait until something is
    /// different.
    #[serde(default)]
    pub seen: Option<u64>,
}

/// How far the runtime has recorded reports. The numbers of one series only go
/// up, and mean nothing in another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    pub series: u64,
    pub number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watched {
    pub seen: u64,
    pub standing: Standing,
    pub conditions: Conditions,
    /// Which series the reports are of. A node that is discarded takes its
    /// series with it.
    #[serde(default)]
    pub series: u64,
    /// The earliest first.
    pub reports: Vec<Report>,
    #[serde(default)]
    pub discards: Option<Discards>,
}

/// What the connection log has lost for want of space that no backup held.
// spec: MPRC#connection-log-storage
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discards {
    /// Which log this is of.
    pub series: u64,
    /// The earliest first.
    pub discarded: Vec<Discarded>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discarded {
    pub number: u64,
    /// When the oldest and newest of the connections were opened.
    pub oldest: Timestamp,
    pub newest: Timestamp,
}

/// How the mesh process is getting on.
// spec: MPRC#unreadable-state
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Standing {
    /// It has no node, and waits to be told whether to begin one.
    Waiting,
    Running,
    Unreadable {
        /// The name of the file at fault.
        file: String,
        problem: String,
    },
    /// Its state is undamaged, and it is of a version that can't use it.
    // spec: MPRC#mesh-state-migrations
    Unusable {
        problem: String,
    },
}

/// What is so at the moment, of what the runtime holds a fault for.
// spec: FLT#mesh-faults
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conditions {
    /// The host's identities that another machine has as well.
    #[serde(default)]
    pub shared: Vec<NodeSummary>,
    /// The removals that an operator of this host has yet to decide on.
    #[serde(default)]
    pub pending: Vec<Removal>,
    /// How many more of those there are.
    // spec: MPRC#reports
    #[serde(default)]
    pub pending_unlisted: usize,
    /// The removals of this host's own identities.
    #[serde(default)]
    pub removed: Vec<Removal>,
    /// The Canopy nodes that this host trusts, where they are of more than one
    /// environment.
    #[serde(default)]
    pub mixed: Vec<NodeSummary>,
    #[serde(default)]
    pub mixed_unlisted: usize,
    #[serde(default)]
    pub blocked: Vec<Blocked>,
    // spec: MPRC#reports
    #[serde(default)]
    pub blocked_unlisted: usize,
    // spec: MSVC#links
    #[serde(default)]
    pub refused: Vec<RefusedLink>,
    /// The nodes with a link that this host does not trust.
    // spec: SITE#endpoint-addressing
    #[serde(default)]
    pub untrusted: BTreeSet<String>,
    /// Why containers' traffic cannot get to the mesh process.
    // spec: INFRA#mesh-link-endpoint
    #[serde(default)]
    pub no_device: Option<String>,
    /// Why the connection log can't be read or written.
    // spec: MPRC#connection-log-storage
    #[serde(default)]
    pub log_failed: Option<String>,
}

/// A link whose peer exposes no such service to this host.
// spec: MSVC#links
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedLink {
    pub node: NodeSummary,
    pub port: u16,
    pub protocol: Protocol,
}

/// A peer whose host answers while its mesh port does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocked {
    pub node: NodeSummary,
    /// The address and port that do not answer.
    pub address: String,
}

/// Something that happened, for the runtime to record.
// spec: MPRC#reports
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub number: u64,
    pub at: Timestamp,
    /// Whoever asked for it, as the runtime gave them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<Actor>,
    #[serde(deserialize_with = "read_change")]
    pub what: Option<MeshChange>,
}

/// Read what a report is of, or nothing where a later version of the mesh
/// process has something to say that this one does not know.
// spec: MPRC#versions
pub fn read_change<'de, D: Deserializer<'de>>(from: D) -> Result<Option<MeshChange>, D::Error> {
    let what = Value::deserialize(from)?;
    let is_new = |kind| !MeshChange::VARIANTS.contains(&kind);
    match MeshChange::deserialize(&what) {
        Err(_) if what.is_null() || what["type"].as_str().is_some_and(is_new) => Ok(None),
        read => read.map(Some).map_err(D::Error::custom),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveParams {
    /// Node IDs and mesh names.
    pub nodes: Vec<String>,
    /// Whether this is for changing what the host has in its mesh, which it
    /// can't while it is leaving.
    // spec: MSHM#refusals
    #[serde(default)]
    pub to_change: bool,
}

/// What was found for each node asked about, in the same order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    /// Nothing where there is no telling which node is meant.
    pub node: Option<NodeSummary>,
    /// Whether it is an identity of this host.
    pub own: bool,
    /// Why it can't be told, or that the host does not trust the node.
    pub problem: Option<OiError>,
}

/// Which entries of the connection log to take.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmarkedParams {
    /// Only those numbered above this.
    #[serde(default)]
    pub after: i64,
    pub limit: usize,
}

/// Entries that have ended and that no backup is known to hold.
// spec: MPRC#connection-log-storage
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unmarked {
    /// Which log they are of.
    pub series: u64,
    /// The earliest first.
    pub connections: Vec<LoggedConnection>,
    pub more: bool,
}

/// Entries that a successful backup holds.
// spec: MPRC#connection-log-storage
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkParams {
    pub series: u64,
    /// The first and last of each run of numbers.
    pub held: Vec<(i64, i64)>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // spec: MPRC#versions
    #[test]
    fn what_a_later_version_adds_is_passed_over() {
        let read = |what| {
            let report = json!({"number": 7, "at": "2026-12-26T00:00:00Z", "what": what});
            serde_json::from_value::<Report>(report)
        };
        let report = read(json!({"type": "MeshGrewWings", "span": 3})).unwrap();
        assert_eq!(report.what, None);
        // The mesh process hands on what it does not know itself.
        assert_eq!(read(json!(report.what)).unwrap(), report);
        for garbled in [
            json!({"type": "MeshJoined"}),
            json!({"type": "MeshJoined", "node_id": "n", "node_type": "MeshGrewWings"}),
            json!({"node_id": "n"}),
            json!("MeshGrewWings"),
        ] {
            assert!(read(garbled.clone()).is_err(), "{garbled}");
        }

        let told: Told = serde_json::from_value(json!({
            "sealed": true, "begun": false, "colour": "green",
        }))
        .unwrap();
        assert!(told.sealed && told.names.is_empty() && told.relaying.enabled);
        let request: Request = serde_json::from_value(json!({"method": HELLO, "x": 1})).unwrap();
        assert_eq!(request.params, Value::Null);
    }
}
