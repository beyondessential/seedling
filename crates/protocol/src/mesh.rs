//! Params and results of the mesh management methods.
//!
//! An operator sees through these the mesh their host is in, admits other
//! hosts to it, joins and leaves one, and decides whom the host trusts. Node
//! IDs and tickets are carried in their text forms.

use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::OiError;

pub mod services;

/// The port every node takes mesh connections at, on UDP. The runtime keeps it
/// on TCP as well.
// spec: MCON#port-reservation
pub const MESH_PORT: u16 = 6374;

// spec: MSHM#shared-forms
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeType {
    HostSigner,
    HostMember,
    DeviceSigner,
    DeviceMember,
}

impl NodeType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HostSigner => "host_signer",
            Self::HostMember => "host_member",
            Self::DeviceSigner => "device_signer",
            Self::DeviceMember => "device_member",
        }
    }
}

/// What every object that describes a node carries.
// spec: MSHM#shared-forms
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSummary {
    pub node_id: String,
    pub mesh_name: String,
    pub description: Option<String>,
    pub node_type: Option<NodeType>,
    pub dormant: bool,
}

impl NodeSummary {
    /// What a person knows the node by: its mesh name, after its description
    /// where it has one.
    // spec: MADR#descriptions
    pub fn called(&self) -> String {
        match &self.description {
            Some(description) => format!("{description} ({})", self.mesh_name),
            None => self.mesh_name.clone(),
        }
    }
}

// spec: MSHM#status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshState {
    Running,
    Unreadable,
    Unusable,
    Unavailable,
}

/// Result of `/mesh/status`. Every member but the first two and the
/// description is `None` unless the mesh is running.
// spec: MSHM#status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusResult {
    pub state: MeshState,
    pub problem: Option<String>,
    pub alone: Option<bool>,
    pub description: Option<String>,
    pub node_type: Option<NodeType>,
    pub identities: Option<Vec<Identity>>,
    pub addresses: Option<Vec<AnnouncedAddress>>,
    pub names: Option<Vec<String>>,
    pub secret_behind: Option<Vec<NodeSummary>>,
    // spec: MSHM#long-lists
    pub secret_behind_unlisted: Option<usize>,
    pub canopy_nodes: Option<Vec<NodeSummary>>,
    pub canopy_nodes_unlisted: Option<usize>,
    pub former_secrets: Option<usize>,
    pub secret_changed_at: Option<Timestamp>,
    pub relaying: Option<Relaying>,
}

impl StatusResult {
    /// The status of a host whose mesh process has nothing to say of itself.
    pub fn without_a_node(
        state: MeshState,
        problem: impl Into<String>,
        description: Option<String>,
    ) -> Self {
        Self {
            state,
            problem: Some(problem.into()),
            alone: None,
            description,
            node_type: None,
            identities: None,
            addresses: None,
            names: None,
            secret_behind: None,
            secret_behind_unlisted: None,
            canopy_nodes: None,
            canopy_nodes_unlisted: None,
            former_secrets: None,
            secret_changed_at: None,
            relaying: None,
        }
    }
}

/// Whether a host relays for other nodes, and how fast it may.
// spec: MRLY#relaying
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelaySettings {
    pub enabled: bool,
    /// The most it may relay, in bits per second.
    pub limit: Option<u64>,
}

// spec: MSHM#setting-how-the-host-relays
impl Default for RelaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            limit: None,
        }
    }
}

/// How a host relays, as its status says.
// spec: MSHM#status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relaying {
    #[serde(flatten)]
    pub settings: RelaySettings,
    /// How fast it is relaying now, in bits per second.
    pub rate: u64,
}

// spec: MSHM#status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub node_id: String,
    pub mesh_name: String,
    pub mesh_address: String,
    pub node_type: Option<NodeType>,
    pub primary: bool,
}

// spec: MSHM#status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncedAddress {
    pub address: String,
    pub learned: bool,
    pub seen_at: Option<Timestamp>,
}

// spec: MSHM#listing-nodes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Direct,
    Relayed,
    Idle,
    None,
}

/// A network of the host's that the mesh does not use by itself.
// spec: MPRC#excluded-interfaces
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExcludedNetwork {
    Tailscale,
    /// The host's own containers'.
    Containers,
}

/// An address that a node is not tried at.
// spec: MSHM#listing-nodes
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressLeftOut {
    pub address: String,
    /// The one it leads over.
    pub network: ExcludedNetwork,
}

/// Result of `/mesh/nodes/list`.
// spec: MSHM#listing-nodes
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodesResult {
    pub nodes: Vec<Node>,
    /// How many more there are.
    // spec: MSHM#long-lists
    pub unlisted: usize,
}

/// An entry of `/mesh/nodes/list`.
// spec: MSHM#listing-nodes
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    #[serde(flatten)]
    pub node: NodeSummary,
    pub mesh_address: String,
    pub route: Route,
    /// The first of the relays it is reached through, in order from the host.
    #[serde(default)]
    pub relays: Vec<NodeSummary>,
    #[serde(default)]
    pub relays_unlisted: usize,
    pub last_connected_at: Option<Timestamp>,
    pub last_heard_at: Option<Timestamp>,
    pub admitted_by: NodeSummary,
    pub admitted_by_revoked: bool,
    pub addresses: Vec<String>,
    /// For a host out of direct reach, the addresses it is not tried at. Each
    /// can be given for it as it stands.
    #[serde(default)]
    pub addresses_left_out: Vec<AddressLeftOut>,
    /// The host would trust it if it could read every admission that it holds.
    #[serde(default)]
    pub unread: bool,
    /// The host and the node run versions that do not work together.
    #[serde(default)]
    pub incompatible: bool,
}

/// A member that has to be there, `null` or not.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(deserializer)
}

// spec: MSHM#setting-the-description
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DescribeParams {
    #[serde(deserialize_with = "present")]
    pub description: Option<String>,
}

// spec: MSHM#setting-the-names-the-host-announces
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamesParams {
    pub names: Vec<String>,
}

// spec: MSHM#setting-a-peers-addresses
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressesParams {
    pub node: String,
    pub addresses: Vec<String>,
}

/// Changes to how the host relays. What is absent stays as it was.
// spec: MSHM#setting-how-the-host-relays
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayingParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The new limit, which is nothing where the limit is to be taken away.
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit: Option<Option<u64>>,
}

impl RelayingParams {
    /// Say what is wrong with them, if anything is.
    pub fn check(&self) -> Result<(), OiError> {
        match (self.enabled, self.limit) {
            (None, None) => Err(OiError::invalid(
                "say whether to relay, or the limit on it, or both",
            )),
            (_, Some(Some(0))) => Err(OiError::invalid(
                "a limit is at least 1 bit per second, and turning relaying off stops it altogether",
            )),
            _ => Ok(()),
        }
    }
}

/// A member that means one thing when it's `null` and another when it's absent.
fn given<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

// spec: MSHM#listing-what-is-relayed
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathUse {
    InUse,
    Backup,
}

/// An entry of `/mesh/relaying/list`.
// spec: MSHM#listing-what-is-relayed
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayedPair {
    pub nodes: [NodeSummary; 2],
    #[serde(rename = "use")]
    pub usage: PathUse,
    /// How fast it is relayed for now, in bits per second.
    pub rate: u64,
    /// How many bytes were relayed for it over the last day.
    pub carried: u64,
}

// spec: MSHM#issuing-an-invite
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IssueInviteParams {
    pub node_type: NodeType,
    pub addresses: Vec<String>,
    pub days: u32,
}

impl Default for IssueInviteParams {
    fn default() -> Self {
        Self {
            node_type: NodeType::HostSigner,
            addresses: Vec::new(),
            days: 1,
        }
    }
}

/// An entry of `/mesh/invites/list`.
// spec: MSHM#listing-invites
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub invite_id: String,
    pub node_type: NodeType,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    pub held_for: Option<NodeSummary>,
}

/// A ticket, which debug output leaves out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketText(pub String);

// spec: MSHM#events
impl fmt::Debug for TicketText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt("<redacted>", f)
    }
}

/// Result of `/mesh/invites/issue`, the one place a ticket is given out.
// spec: MSHM#issuing-an-invite
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedInvite {
    #[serde(flatten)]
    pub invite: Invite,
    pub ticket: TicketText,
}

// spec: MSHM#cancelling-an-invite
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelInviteParams {
    pub invite_id: String,
}

// spec: MSHM#joining
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinParams {
    pub ticket: TicketText,
    /// The hosts that an operator has agreed to join, from an earlier result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmed: Vec<String>,
}

// spec: MSHM#joining
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinOutcome {
    Joined,
    Renewed,
    Unconfirmed,
}

// spec: MSHM#joining
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinResult {
    pub outcome: JoinOutcome,
    pub node: NodeSummary,
    /// Those not yet agreed to first.
    pub hosts: Vec<NodeSummary>,
    // spec: MSHM#long-lists
    pub hosts_unlisted: usize,
    pub devices: u64,
    pub removed: Vec<NodeSummary>,
    pub removed_unlisted: usize,
}

// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Retired,
    Revoked,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Retired => "retired",
            Self::Revoked => "revoked",
        }
    }
}

/// What an operator chooses as they remove a node.
// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    /// Given for a signer only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undo: Vec<String>,
}

/// A removal to review.
// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalParams {
    pub node: String,
    #[serde(flatten)]
    pub choices: Choices,
}

// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub review: String,
    pub node: NodeSummary,
    /// Whether the server cannot read how the node was let in.
    pub node_is_unread: bool,
    /// The unread nodes that would stop being ones.
    #[serde(default)]
    pub unread: Vec<NodeSummary>,
    // spec: MSHM#long-lists
    #[serde(default)]
    pub unread_unlisted: usize,
    pub admitted: Vec<Admitted>,
    pub admitted_unlisted: usize,
    pub removed: Vec<Removed>,
    pub removed_unlisted: usize,
}

/// A node that the signer being removed let in, or that one it let in did.
// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Admitted {
    #[serde(flatten)]
    pub node: NodeSummary,
    pub admitted_by: NodeSummary,
    pub kept: bool,
}

/// A node whose removal by the signer being removed can be undone.
// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    #[serde(flatten)]
    pub node: NodeSummary,
    pub removed_by: NodeSummary,
    pub undone: bool,
    pub trusted_after: bool,
}

/// A removal to make, as it was reviewed.
// spec: MSHM#removing-a-node
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveParams {
    #[serde(flatten)]
    pub removal: RemovalParams,
    pub review: String,
}

// spec: MSHM#listing-removals
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalState {
    Pending,
    Dismissed,
    Removed,
    Own,
}

/// Result of `/mesh/removals/list`.
// spec: MSHM#listing-removals
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalsResult {
    pub removals: Vec<Removal>,
    /// How many more there are.
    // spec: MSHM#long-lists
    pub unlisted: usize,
}

/// An entry of `/mesh/removals/list`.
// spec: MSHM#listing-removals
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removal {
    pub node: NodeSummary,
    pub state: RemovalState,
    /// The first that the host heard of.
    pub signers: Vec<NodeSummary>,
    pub signers_unlisted: usize,
    pub reason: Option<Reason>,
    pub keep: Vec<String>,
    pub undo: Vec<String>,
    /// How many more nodes those two would have.
    // spec: MSHM#long-lists
    pub choices_unlisted: usize,
}

// spec: MSHM#dismissing-a-removal
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissParams {
    pub node: String,
}

/// Result of `/mesh/leave` and `/mesh/identities/give-up`.
// spec: MSHM#leaving
// spec: MSHM#identities
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaveResult {
    pub told: Option<Vec<NodeSummary>>,
    // spec: MSHM#long-lists
    pub told_unlisted: usize,
}

// spec: MSHM#rotating-the-stealth-secret
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndFormerResult {
    pub ended: usize,
}

// spec: MSHM#identities
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddIdentityParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<TicketText>,
}

/// An identity of the host, as `/mesh/identities/add` names the one it made
/// and the other identity methods take one.
// spec: MSHM#identities
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRef {
    pub node_id: String,
}

// spec: MSHM#replacing-the-mesh-process
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceResult {
    pub version: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn summary() -> NodeSummary {
        NodeSummary {
            node_id: "ab".repeat(32),
            mesh_name: "babab-babab-babab-babab.mesh".into(),
            description: None,
            node_type: Some(NodeType::HostMember),
            dormant: false,
        }
    }

    // spec: MSHM#events
    #[test]
    fn no_ticket_shows_in_debug_output() {
        let issued = IssuedInvite {
            invite: Invite {
                invite_id: "1".into(),
                node_type: NodeType::HostSigner,
                issued_at: Timestamp::UNIX_EPOCH,
                expires_at: Timestamp::UNIX_EPOCH,
                held_for: None,
            },
            ticket: TicketText("sesame".into()),
        };
        let join = JoinParams {
            ticket: TicketText("sesame".into()),
            confirmed: vec![],
        };
        let add = AddIdentityParams {
            ticket: Some(TicketText("sesame".into())),
        };
        for shown in [
            format!("{issued:?}"),
            format!("{join:?}"),
            format!("{add:?}"),
        ] {
            assert!(!shown.contains("sesame"), "{shown}");
            assert!(shown.contains("redacted"), "{shown}");
        }
    }

    // spec: MSHM#listing-nodes
    #[test]
    fn a_summary_lies_flat_in_what_describes_a_node() {
        let node = Node {
            node: summary(),
            mesh_address: "fd00::1".into(),
            route: Route::None,
            relays: vec![],
            relays_unlisted: 0,
            last_connected_at: None,
            last_heard_at: None,
            admitted_by: summary(),
            admitted_by_revoked: false,
            addresses: vec![],
            addresses_left_out: vec![],
            unread: false,
            incompatible: false,
        };
        let mut wire = serde_json::to_value(&node).unwrap();
        assert_eq!(wire["node_type"], "host_member");
        assert_eq!(wire["route"], "none");
        assert_eq!(wire["admitted_by"]["mesh_name"], summary().mesh_name);
        // spec: MPRC#versions
        // A mesh process of an earlier version says nothing of these.
        for (later, default) in [
            ("addresses_left_out", json!([])),
            ("unread", json!(false)),
            ("incompatible", json!(false)),
        ] {
            let said = wire.as_object_mut().unwrap().remove(later);
            assert_eq!(said, Some(default));
        }
        assert_eq!(serde_json::from_value::<Node>(wire).unwrap(), node);
    }

    #[test]
    fn what_is_left_out_of_a_request_has_its_default() {
        // spec: MSHM#issuing-an-invite
        let invite: IssueInviteParams = serde_json::from_value(json!({})).unwrap();
        assert_eq!(invite, IssueInviteParams::default());
        assert_eq!((invite.node_type, invite.days), (NodeType::HostSigner, 1));
        // spec: MSHM#joining
        let join: JoinParams = serde_json::from_value(json!({"ticket": "t"})).unwrap();
        assert!(join.confirmed.is_empty());
        // spec: MSHM#reviewing-a-removal
        let review: RemovalParams = serde_json::from_value(json!({"node": "n"})).unwrap();
        assert_eq!(review.choices, Choices::default());
        assert_eq!(serde_json::to_value(&review).unwrap(), json!({"node": "n"}));
    }

    // spec: MSHM#setting-the-description
    #[test]
    fn a_description_is_taken_away_only_by_saying_so() {
        let none: DescribeParams = serde_json::from_value(json!({"description": null})).unwrap();
        assert_eq!(none.description, None);
        assert!(serde_json::from_value::<DescribeParams>(json!({})).is_err());
    }

    // spec: MSHM#setting-how-the-host-relays
    #[test]
    fn a_limit_left_out_is_not_a_limit_taken_away() {
        for (written, read) in [
            (json!({}), RelayingParams::default()),
            (
                json!({"enabled": false}),
                RelayingParams {
                    enabled: Some(false),
                    limit: None,
                },
            ),
            (
                json!({"limit": null}),
                RelayingParams {
                    enabled: None,
                    limit: Some(None),
                },
            ),
            (
                json!({"limit": 10_000_000}),
                RelayingParams {
                    enabled: None,
                    limit: Some(Some(10_000_000)),
                },
            ),
        ] {
            assert_eq!(serde_json::to_value(read).unwrap(), written);
            assert_eq!(
                serde_json::from_value::<RelayingParams>(written).unwrap(),
                read
            );
        }
        for wrong in [
            json!({"limit": -1}),
            json!({"limit": 1.5}),
            json!({"limit": "1"}),
        ] {
            assert!(
                serde_json::from_value::<RelayingParams>(wrong.clone()).is_err(),
                "{wrong}"
            );
        }
        for (given, is_right) in [
            (json!({}), false),
            (json!({"limit": 0}), false),
            (json!({"enabled": true, "limit": 0}), false),
            (json!({"limit": 1}), true),
            (json!({"limit": null}), true),
            (json!({"enabled": false}), true),
        ] {
            let read: RelayingParams = serde_json::from_value(given.clone()).unwrap();
            assert_eq!(read.check().is_ok(), is_right, "{given}");
        }
    }

    // spec: MSHM#listing-what-is-relayed
    #[test]
    fn a_pair_says_how_it_is_used() {
        let pair = RelayedPair {
            nodes: [summary(), summary()],
            usage: PathUse::InUse,
            rate: 1,
            carried: 2,
        };
        let wire = serde_json::to_value(&pair).unwrap();
        assert_eq!(wire["use"], "in_use");
        assert_eq!(serde_json::from_value::<RelayedPair>(wire).unwrap(), pair);
    }
}
