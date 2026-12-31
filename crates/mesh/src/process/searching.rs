//! Finding services across the mesh for an operator.

use std::collections::BTreeMap;

use grove::{
    id::NodeId,
    node::Searched,
    service::{MAX_TAGS, Protocol, ServiceName, Wanted},
};
use seedling_core::reserved::is_reserved_exposed_service;
use seedling_protocol::{
    REQUEST_LIMIT,
    error::OiError,
    mesh::{
        NodeSummary,
        services::{self, FindParams, FindResult, FoundService, OfferedService},
    },
};
use serde::Serialize;

use super::{Process, answers::Answer};
use crate::forms;

/// How many bytes the nodes and services of an answer can come to. What is
/// around them takes the rest of what the runtime and its clients accept.
const ROOM: usize = REQUEST_LIMIT - (1 << 16);

/// What the name of a member and the punctuation around it come to, at the most,
/// for a service or a node of an answer.
const AROUND: usize = 16;

/// What each node that was asked offers, by its ID.
type Found = BTreeMap<NodeId, (NodeSummary, Vec<OfferedService>)>;

fn wanted(params: &FindParams) -> Answer<Wanted> {
    let name = |text: &String| -> Answer<ServiceName> {
        text.parse()
            .map_err(|why| OiError::invalid(format!("{text:?} is not a name or tag: {why}")))
    };
    if params.tags.len() > MAX_TAGS {
        return Err(OiError::invalid(format!(
            "a service has no more than {MAX_TAGS} tags"
        )));
    }
    Ok(Wanted {
        name: params.name.as_ref().map(name).transpose()?,
        tags: params.tags.iter().map(name).collect::<Result<_, _>>()?,
        protocol: params.protocol.map(|protocol| match protocol {
            services::Protocol::Tcp => Protocol::Tcp,
            services::Protocol::Udp => Protocol::Udp,
        }),
    })
}

fn size(of: &impl Serialize) -> Answer<usize> {
    let written = serde_json::to_vec(of).map_err(OiError::internal)?;
    Ok(written.len() + AROUND)
}

/// The nodes whose services there is no room for, once those with the fewest
/// have been given theirs.
// spec: MSHM#finding-services
fn leave_out(found: &Found, not_asked: &[NodeSummary], room: usize) -> Answer<Vec<NodeId>> {
    let mut taken = 0;
    for node in not_asked {
        taken += size(node)?;
    }
    let mut sizes = Vec::new();
    for (id, (node, services)) in found {
        // Every node is named once at the least, whether or not its services
        // are left out.
        let named = size(node)?;
        taken += named;
        let mut whole = 0;
        for service in services {
            whole += size(service)? + named;
        }
        sizes.push((services.len(), *id, whole));
    }
    sizes.sort_unstable();
    let mut left_out = Vec::new();
    for (_, id, whole) in sizes {
        match taken + whole <= room {
            true => taken += whole,
            false => left_out.push(id),
        }
    }
    Ok(left_out)
}

impl Process {
    // spec: MSHM#finding-services
    pub(super) async fn find(&self, params: FindParams) -> Answer<FindResult> {
        let live = self.live()?;
        let mut search = live.node.search(wanted(&params)?, params.devices);
        let mut found = Found::new();
        let mut not_asked = BTreeMap::new();
        while let Some(searched) = search.next().await {
            match searched {
                Searched::Offers(node, offered) => {
                    // spec: IDN#reserved-names
                    let offered = offered
                        .iter()
                        .filter(|service| !is_reserved_exposed_service(service.name.as_str()));
                    let offered = offered.map(forms::offered).collect();
                    found.insert(node, (forms::summary(&live.node, node), offered));
                }
                Searched::NotAsked(node) => {
                    not_asked.insert(node, forms::summary(&live.node, node));
                }
            }
        }
        let named: Vec<_> = not_asked.values().cloned().collect();
        for id in leave_out(&found, &named, ROOM)? {
            if let Some((node, _)) = found.remove(&id) {
                not_asked.insert(id, node);
            }
        }
        let services = found.into_values().flat_map(|(node, services)| {
            services.into_iter().map(move |service| FoundService {
                node: node.clone(),
                service,
            })
        });
        Ok(FindResult {
            services: services.collect(),
            not_asked: not_asked.into_values().collect(),
            devices: search.includes_devices(),
        })
    }
}

#[cfg(test)]
mod tests {
    use seedling_protocol::mesh::NodeType;

    use super::*;

    fn node(n: u8) -> (NodeId, NodeSummary) {
        let id = NodeId::from_bytes([n; NodeId::LEN]);
        let summary = NodeSummary {
            node_id: id.to_string(),
            mesh_name: format!("{n}.mesh.internal"),
            description: Some("\u{1}\"".repeat(20)),
            node_type: Some(NodeType::HostSigner),
            dormant: false,
        };
        (id, summary)
    }

    fn services(count: usize) -> Vec<OfferedService> {
        let service = OfferedService {
            name: "web".into(),
            port: 443,
            protocol: services::Protocol::Tcp,
            tags: vec!["tag".into(); 3],
        };
        vec![service; count]
    }

    // spec: MSHM#finding-services
    #[test]
    fn a_node_with_too_many_services_costs_the_others_none() {
        let counts = [(1, 100_000), (2, 3), (3, 0), (4, 5)];
        let found: Found = counts
            .into_iter()
            .map(|(n, count)| (node(n).0, (node(n).1, services(count))))
            .collect();
        let left_out = leave_out(&found, &[node(5).1], ROOM).unwrap();
        assert_eq!(left_out, [node(1).0]);
        assert!(leave_out(&found, &[], usize::MAX).unwrap().is_empty());
    }

    // spec: MSHM#finding-services
    #[test]
    fn an_answer_is_within_its_room() {
        let found: Found = (1..=9)
            .map(|n| (node(n).0, (node(n).1, services(n.into()))))
            .collect();
        for room in (4_000..40_000).step_by(1_000) {
            let left_out = leave_out(&found, &[], room).unwrap();
            let is_in = |id: &NodeId| !left_out.contains(id);
            let result = FindResult {
                services: found
                    .iter()
                    .filter(|(id, _)| is_in(id))
                    .flat_map(|(_, (node, services))| {
                        services.iter().map(|service| FoundService {
                            node: node.clone(),
                            service: service.clone(),
                        })
                    })
                    .collect(),
                not_asked: left_out.iter().map(|id| found[id].0.clone()).collect(),
                devices: false,
            };
            let written = serde_json::to_vec(&result).unwrap().len();
            assert!(written <= room + 100, "{written} in {room}");
            let kept: Vec<_> = found.keys().map(is_in).collect();
            assert!(kept.is_sorted_by(|a, b| a >= b), "the fewest first");
        }
    }
}
