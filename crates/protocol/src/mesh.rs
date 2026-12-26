//! Params and results of the mesh management methods.
//!
//! An operator sees through these the mesh their host is in, admits other
//! hosts to it, joins and leaves one, and decides whom the host trusts. Node
//! IDs and tickets are carried in their text forms.

use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};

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

    pub fn is_host(self) -> bool {
        matches!(self, Self::HostSigner | Self::HostMember)
    }

    pub fn is_signer(self) -> bool {
        matches!(self, Self::HostSigner | Self::DeviceSigner)
    }

    fn host_signer() -> Self {
        Self::HostSigner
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

// spec: MSHM#status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshState {
    Running,
    Unreadable,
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
    pub canopy_nodes: Option<Vec<NodeSummary>>,
    pub former_secrets: Option<usize>,
    pub secret_changed_at: Option<Timestamp>,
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
            canopy_nodes: None,
            former_secrets: None,
            secret_changed_at: None,
        }
    }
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
    Idle,
    None,
}

/// An entry of `/mesh/nodes/list`.
// spec: MSHM#listing-nodes
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    #[serde(flatten)]
    pub node: NodeSummary,
    pub mesh_address: String,
    pub route: Route,
    pub last_connected_at: Option<Timestamp>,
    pub last_heard_at: Option<Timestamp>,
    pub admitted_by: NodeSummary,
    pub admitted_by_revoked: bool,
    pub addresses: Vec<String>,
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

// spec: MSHM#issuing-an-invite
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueInviteParams {
    #[serde(default = "NodeType::host_signer")]
    pub node_type: NodeType,
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default = "one_day")]
    pub days: u32,
}

fn one_day() -> u32 {
    1
}

impl Default for IssueInviteParams {
    fn default() -> Self {
        Self {
            node_type: NodeType::HostSigner,
            addresses: Vec::new(),
            days: one_day(),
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

/// Result of `/mesh/invites/issue`, the one place a ticket is given out.
// spec: MSHM#issuing-an-invite
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedInvite {
    #[serde(flatten)]
    pub invite: Invite,
    pub ticket: String,
}

// spec: MSHM#events
impl fmt::Debug for IssuedInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedInvite")
            .field("invite", &self.invite)
            .field("ticket", &"<redacted>")
            .finish()
    }
}

// spec: MSHM#cancelling-an-invite
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelInviteParams {
    pub invite_id: String,
}

// spec: MSHM#joining
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinParams {
    pub ticket: String,
    /// The hosts that an operator has agreed to join, from an earlier result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmed: Vec<String>,
}

// spec: MSHM#events
impl fmt::Debug for JoinParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinParams")
            .field("ticket", &"<redacted>")
            .field("confirmed", &self.confirmed)
            .finish()
    }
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
    pub hosts: Vec<NodeSummary>,
    pub devices: u64,
    pub removed: Vec<NodeSummary>,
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
    pub admitted: Vec<Admitted>,
    pub removed: Vec<Removed>,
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

/// A device that the signer being removed had itself removed.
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

impl RemovalState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Dismissed => "dismissed",
            Self::Removed => "removed",
            Self::Own => "own",
        }
    }
}

/// An entry of `/mesh/removals/list`.
// spec: MSHM#listing-removals
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removal {
    pub node: NodeSummary,
    pub state: RemovalState,
    pub signers: Vec<NodeSummary>,
    pub reason: Option<Reason>,
    pub keep: Vec<String>,
    pub undo: Vec<String>,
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
}

// spec: MSHM#rotating-the-stealth-secret
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndFormerResult {
    pub ended: usize,
}

// spec: MSHM#identities
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddIdentityParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
}

// spec: MSHM#events
impl fmt::Debug for AddIdentityParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddIdentityParams")
            .field("ticket", &self.ticket.as_ref().map(|_| "<redacted>"))
            .finish()
    }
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
            ticket: "sesame".into(),
        };
        let join = JoinParams {
            ticket: "sesame".into(),
            confirmed: vec![],
        };
        let add = AddIdentityParams {
            ticket: Some("sesame".into()),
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
            last_connected_at: None,
            last_heard_at: None,
            admitted_by: summary(),
            admitted_by_revoked: false,
            addresses: vec![],
        };
        let wire = serde_json::to_value(&node).unwrap();
        assert_eq!(wire["node_type"], "host_member");
        assert_eq!(wire["route"], "none");
        assert_eq!(wire["admitted_by"]["mesh_name"], summary().mesh_name);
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
}
