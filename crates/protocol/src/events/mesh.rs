//! The events of the mesh the host is in.

use std::sync::Arc;

use jiff::Timestamp;
use serde::Serialize;

use crate::{actor::Actor, mesh::NodeType};

// spec: EVT#mesh-events
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MeshEvent {
    #[serde(flatten)]
    pub what: MeshChange,
    pub timestamp: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<Arc<Actor>>,
}

/// What a mesh event is of, under the event's type.
// spec: EVT#mesh-events
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type")]
pub enum MeshChange {
    #[serde(rename = "MeshInviteIssued")]
    InviteIssued {
        invite_id: String,
        node_type: NodeType,
        expires_at: Timestamp,
    },
    #[serde(rename = "MeshInviteCancelled")]
    InviteCancelled { invite_id: String },
    #[serde(rename = "MeshNodeAdmitted")]
    NodeAdmitted {
        node_id: String,
        node_type: NodeType,
        #[serde(skip_serializing_if = "Option::is_none")]
        invite_id: Option<String>,
    },
    #[serde(rename = "MeshJoined")]
    Joined {
        mesh_id: String,
        previous_mesh_id: String,
        node_id: String,
        node_type: NodeType,
    },
    #[serde(rename = "MeshLeft")]
    Left {
        mesh_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        previous_mesh_id: Option<String>,
        node_id: String,
    },
    #[serde(rename = "MeshNodeApproved")]
    NodeApproved {
        node_id: String,
        node_type: NodeType,
    },
    #[serde(rename = "MeshNodeDistrusted")]
    NodeDistrusted(MeshEntry),
    #[serde(rename = "MeshEntryUndone")]
    EntryUndone(MeshEntry),
    #[serde(rename = "MeshStatementPending")]
    StatementPending(MeshEntry),
    #[serde(rename = "MeshStatementDismissed")]
    StatementDismissed(MeshEntry),
    #[serde(rename = "MeshDescriptionChanged")]
    DescriptionChanged { text: Option<String> },
    #[serde(rename = "MeshNamesChanged")]
    NamesChanged { names: Vec<String> },
    #[serde(rename = "MeshPeerAddressesChanged")]
    PeerAddressesChanged {
        node_id: String,
        addresses: Vec<String>,
    },
    #[serde(rename = "MeshSecretRotated")]
    SecretRotated,
    #[serde(rename = "MeshFormerSecretsEnded")]
    FormerSecretsEnded { count: usize },
    #[serde(rename = "MeshPrimaryIdentityChanged")]
    PrimaryIdentityChanged { node_id: String },
    #[serde(rename = "MeshIdentityGivenUp")]
    IdentityGivenUp { node_id: String },
    #[serde(rename = "MeshProcessReplaced")]
    ProcessReplaced {
        version: String,
        previous_version: Option<String>,
    },
}

/// The distrust entry that an event is of.
// spec: EVT#mesh-events
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MeshEntry {
    pub node_id: String,
    pub statement_id: String,
    pub signer: String,
}

#[cfg(test)]
mod tests {
    use serde_json::{json, to_value};

    use super::*;
    use crate::events::{OiEvent, new_event_channel};

    // spec: EVT#mesh-events
    #[test]
    fn a_mesh_event_has_the_form_of_every_other() {
        let events = new_event_channel();
        let mut heard = events.subscribe();
        let entry = MeshEntry {
            node_id: "n".into(),
            statement_id: "s".into(),
            signer: "m".into(),
        };
        events.mesh(MeshChange::NodeDistrusted(entry), None);
        let mut event = to_value(heard.try_recv_published().unwrap()).unwrap();
        let object = event.as_object_mut().unwrap();
        assert!(object.remove("event_id").unwrap().is_u64());
        assert!(object.remove("timestamp").unwrap().is_string());
        assert_eq!(
            event,
            json!({
                "type": "MeshNodeDistrusted",
                "node_id": "n", "statement_id": "s", "signer": "m",
            })
        );

        let actor = Arc::new(Actor {
            id: Some("me".into()),
            ..Actor::default()
        });
        events.mesh(MeshChange::DescriptionChanged { text: None }, Some(actor));
        let event = to_value(heard.try_recv().unwrap()).unwrap();
        assert_eq!(event["type"], "MeshDescriptionChanged");
        // One that is null is there all the same, unlike one that is optional.
        assert!(event.as_object().unwrap()["text"].is_null());
        assert_eq!(event["actor"], json!({"id": "me"}));
    }

    // spec: MPRC#reports
    #[test]
    fn an_event_that_cannot_be_recorded_first_is_not_published() {
        let events = new_event_channel();
        let mut heard = events.subscribe();
        let failed = events.mesh_recorded(MeshChange::SecretRotated, None, |_| Err("no"));
        assert_eq!(failed, Err("no"));
        assert!(heard.try_recv().is_err());

        let mut recorded = None;
        events
            .mesh_recorded(MeshChange::SecretRotated, None, |event| {
                recorded = Some(event.event_id);
                Ok::<_, ()>(())
            })
            .unwrap();
        let published = heard.try_recv_published().unwrap();
        assert!(published.recorded);
        assert_eq!(recorded, Some(published.event_id));
        assert!(matches!(published.event, OiEvent::Mesh(_)));
        events.mesh(MeshChange::SecretRotated, None);
        assert!(!heard.try_recv_published().unwrap().recorded);
    }
}
