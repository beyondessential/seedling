//! Params and results of the mesh management methods.
//!
//! An operator sees through these the mesh their host is in, admits other
//! hosts to it, joins and leaves one, and decides whom the host trusts. Node
//! IDs, statement IDs and tickets are carried in their text forms.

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
    pub mesh_id: Option<String>,
    pub alone: Option<bool>,
    pub description: Option<String>,
    pub node_type: Option<NodeType>,
    pub identities: Option<Vec<Identity>>,
    pub addresses: Option<Vec<AnnouncedAddress>>,
    pub names: Option<Vec<String>>,
    pub secret_behind: Option<Vec<NodeSummary>>,
    pub former_secrets: Option<usize>,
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
            mesh_id: None,
            alone: None,
            description,
            node_type: None,
            identities: None,
            addresses: None,
            names: None,
            secret_behind: None,
            former_secrets: None,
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
    pub admitted_by: Option<NodeSummary>,
    pub admitted_by_distrusted: bool,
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
    pub may_move: bool,
}

// spec: MSHM#events
impl fmt::Debug for IssuedInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedInvite")
            .field("invite", &self.invite)
            .field("ticket", &"<redacted>")
            .field("may_move", &self.may_move)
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
    #[serde(default = "NodeType::host_signer")]
    pub admit_as: NodeType,
}

// spec: MSHM#events
impl fmt::Debug for JoinParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinParams")
            .field("ticket", &"<redacted>")
            .field("admit_as", &self.admit_as)
            .finish()
    }
}

// spec: MSHM#joining
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinOutcome {
    Joined,
    Admitted,
    Renewed,
}

// spec: MSHM#joining
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinResult {
    pub outcome: JoinOutcome,
    pub mesh_id: String,
    pub node: NodeSummary,
}

/// What an operator chooses as they distrust a node, by node ID and statement
/// ID.
// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undo: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approve: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_distrust: Vec<String>,
}

// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_id: Option<String>,
    #[serde(flatten)]
    pub choices: Choices,
}

// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub review: String,
    pub node: NodeSummary,
    pub let_in: Vec<LetIn>,
    pub entries: Vec<ReviewedEntry>,
}

// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LetIn {
    #[serde(flatten)]
    pub node: NodeSummary,
    pub trusted_after: bool,
    pub through: Vec<NodeSummary>,
    pub kept: bool,
    pub may_keep: bool,
    pub may_approve: bool,
}

// spec: MSHM#reviewing-a-removal
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewedEntry {
    pub statement_id: String,
    pub node: NodeSummary,
    pub signer: NodeSummary,
    pub in_force_now: bool,
    pub in_force_after: bool,
}

// spec: MSHM#distrusting-a-node
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DistrustParams {
    pub node: String,
    pub review: String,
    #[serde(flatten)]
    pub choices: Choices,
}

/// A distrust entry, as `/mesh/distrust/add` names the one it made and
/// `/mesh/statements/dismiss` takes one.
// spec: MSHM#distrusting-a-node
// spec: MSHM#confirming-and-dismissing
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementRef {
    pub statement_id: String,
}

// spec: MSHM#statements
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementState {
    Pending,
    Applied,
    Dismissed,
    AgainstSelf,
    Disregarded,
}

impl StatementState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Applied => "applied",
            Self::Dismissed => "dismissed",
            Self::AgainstSelf => "against_self",
            Self::Disregarded => "disregarded",
        }
    }
}

/// An entry of `/mesh/statements/list`.
// spec: MSHM#statements
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Statement {
    pub statement_id: String,
    pub node: NodeSummary,
    pub signer: NodeSummary,
    pub state: StatementState,
    pub applied_by: Vec<NodeSummary>,
}

// spec: MSHM#confirming-and-dismissing
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmParams {
    pub statement_id: String,
    pub review: String,
    #[serde(flatten)]
    pub choices: Choices,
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
            may_move: true,
        };
        let join = JoinParams {
            ticket: "sesame".into(),
            admit_as: NodeType::HostSigner,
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
            admitted_by: Some(summary()),
            admitted_by_distrusted: false,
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
        assert_eq!(join.admit_as, NodeType::HostSigner);
        // spec: MSHM#reviewing-a-removal
        let review: ReviewParams = serde_json::from_value(json!({"node": "n"})).unwrap();
        assert_eq!(review.choices, Choices::default());
    }

    // spec: MSHM#setting-the-description
    #[test]
    fn a_description_is_taken_away_only_by_saying_so() {
        let none: DescribeParams = serde_json::from_value(json!({"description": null})).unwrap();
        assert_eq!(none.description, None);
        assert!(serde_json::from_value::<DescribeParams>(json!({})).is_err());
    }
}
