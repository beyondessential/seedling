//! Finding services across the mesh for an operator.

use std::collections::{BTreeMap, BTreeSet};

use grove::{
    id::NodeId,
    node::Searched,
    service::{MAX_TAGS, Protocol, ServiceName, Wanted},
};
use seedling_core::reserved::is_reserved_exposed_service;
use seedling_protocol::{
    error::OiError,
    mesh::{
        NodeSummary,
        services::{self, FindParams, FindResult, FoundService, OfferedService},
    },
};

use super::{Process, answers::Answer};
use crate::{
    forms,
    listing::{self, ROOM, Room, size},
};

/// How many bytes the nodes that could not be asked can come to. The services
/// have the rest, however many nodes there are.
// spec: MSHM#finding-services
const FOR_NOT_ASKED: usize = ROOM / 4;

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

/// Where a node comes among those given room: by how many services it offers,
/// and then by its ID.
type Place = (usize, NodeId);

/// The services of a node that there is room for, as far as is known yet.
struct Kept {
    /// How many bytes its services come to.
    size: usize,
    node: NodeSummary,
    services: Vec<OfferedService>,
}

/// An answer as it is put together from what comes of each node, holding no
/// more services than there is room for.
// spec: MSHM#finding-services
struct Gathered {
    room: usize,
    /// How many bytes of the room are taken.
    taken: usize,
    kept: BTreeMap<Place, Kept>,
    /// The first that there was no room for. What else is taken only grows, so
    /// there is none for it, nor for any after it, however the search goes on.
    full_from: Option<Place>,
    not_asked: BTreeSet<NodeId>,
}

impl Gathered {
    fn new(room: usize) -> Self {
        Self {
            room,
            taken: 0,
            kept: BTreeMap::new(),
            full_from: None,
            not_asked: BTreeSet::new(),
        }
    }

    fn offers(&mut self, id: NodeId, node: NodeSummary, services: Vec<OfferedService>) {
        let named = size(&node);
        let place = (services.len(), id);
        // One with no services is never left out.
        if !services.is_empty() {
            if self.full_from.is_some_and(|full| full < place) {
                self.not_asked.insert(id);
            } else {
                let mut whole = 0;
                for service in &services {
                    whole += size(service) + named;
                }
                self.taken += whole;
                let kept = Kept {
                    size: whole,
                    node,
                    services,
                };
                self.kept.insert(place, kept);
            }
        }
        self.leave_out();
    }

    /// Drop the services there is no room for, those of the nodes with the most
    /// first.
    // spec: MSHM#finding-services
    fn leave_out(&mut self) {
        while self.taken > self.room {
            let Some((place, last)) = self.kept.pop_last() else {
                return;
            };
            self.taken -= last.size;
            self.full_from = Some(place);
            self.not_asked.insert(place.1);
        }
    }

    #[cfg(test)]
    fn held(&self) -> usize {
        self.kept.values().map(|kept| kept.services.len()).sum()
    }

    /// The services there was room for, in order of the nodes, and the nodes
    /// that could have more.
    // spec: MSHM#finding-services
    fn finish(self) -> (Vec<FoundService>, Vec<NodeId>) {
        let kept = self.kept.into_iter();
        let by_id: BTreeMap<_, _> = kept.map(|((_, id), kept)| (id, kept)).collect();
        let services = by_id.into_values().flat_map(|Kept { node, services, .. }| {
            services.into_iter().map(move |service| FoundService {
                node: node.clone(),
                service,
            })
        });
        (services.collect(), self.not_asked.into_iter().collect())
    }
}

impl Process {
    // spec: MSHM#finding-services
    pub(super) async fn find(&self, params: FindParams) -> Answer<FindResult> {
        let live = self.live()?;
        let mut search = live.node.search(wanted(&params)?, params.devices);
        let mut gathered = Gathered::new(ROOM - FOR_NOT_ASKED);
        while let Some(searched) = search.next().await {
            match searched {
                Searched::Offers(node, offered) => {
                    // spec: IDN#reserved-names
                    let offered = offered
                        .iter()
                        .filter(|service| !is_reserved_exposed_service(service.name.as_str()));
                    let offered = offered.map(forms::offered).collect();
                    gathered.offers(node, forms::summary(&live.node, node), offered);
                }
                Searched::NotAsked(node) => _ = gathered.not_asked.insert(node),
            }
        }
        let (services, mut not_asked) = gathered.finish();
        listing::by_weight(&live.node, &mut not_asked, |node| *node);
        let mut room = Room::of(FOR_NOT_ASKED, 1);
        let not_asked = room.list(not_asked, |node| forms::summary(&live.node, node));
        Ok(FindResult {
            services,
            not_asked: not_asked.listed,
            not_asked_unlisted: not_asked.unlisted,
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

    /// A node, and how many services it offers where it could be asked.
    type Came = (u8, Option<usize>);

    fn gathered(came: &[Came], room: usize) -> Gathered {
        let mut gathered = Gathered::new(room);
        for &(n, count) in came {
            let (id, summary) = node(n);
            match count {
                Some(count) => gathered.offers(id, summary, services(count)),
                None => _ = gathered.not_asked.insert(id),
            }
        }
        gathered
    }

    type Assembled = (Vec<FoundService>, Vec<NodeId>);

    fn assembled(came: &[Came], room: usize) -> Assembled {
        gathered(came, room).finish()
    }

    fn named(nodes: &[u8]) -> Vec<NodeId> {
        let nodes: BTreeSet<_> = nodes.iter().map(|n| node(*n).0).collect();
        nodes.into_iter().collect()
    }

    // spec: MSHM#finding-services
    #[test]
    fn a_node_with_too_many_services_costs_the_others_none() {
        let came = [
            (1, Some(100_000)),
            (2, Some(3)),
            (3, Some(0)),
            (4, Some(5)),
            (5, None),
        ];
        let (services, not_asked) = assembled(&came, ROOM);
        assert_eq!(not_asked, named(&[1, 5]));
        assert_eq!(services.len(), 8);
        let (services, not_asked) = assembled(&came, usize::MAX);
        assert_eq!(not_asked, named(&[5]));
        assert_eq!(services.len(), 100_008);
        assert_eq!(assembled(&came, 0).1, named(&[1, 2, 4, 5]));
    }

    // spec: MSHM#finding-services
    #[test]
    fn an_answer_is_within_its_room() {
        let came: Vec<Came> = (1..=9).map(|n| (n, Some(n.into()))).collect();
        for room in (4_000..40_000).step_by(1_000) {
            let (services, not_asked) = assembled(&came, room);
            let written = serde_json::to_vec(&services).unwrap().len();
            assert!(written <= room, "{written} in {room}");
            let mut by_id: Vec<_> = (1..=9).map(node).collect();
            by_id.sort_by_key(|(id, _)| *id);
            let held: Vec<_> = services.iter().map(|one| &one.node).collect();
            assert!(
                held.is_sorted_by_key(|node| by_id.iter().position(|(_, one)| one == *node)),
                "ordered by node"
            );
            let kept: Vec<_> = (1..=9).map(|n| !not_asked.contains(&node(n).0)).collect();
            assert!(kept.is_sorted_by(|a, b| a >= b), "the fewest first");
        }
    }

    // spec: MSHM#finding-services
    #[test]
    fn an_answer_is_the_same_in_whatever_order_the_nodes_answer() {
        let mut came: Vec<Came> = vec![
            (1, Some(40)),
            (2, Some(3)),
            (3, Some(0)),
            (4, Some(3)),
            (5, None),
            (6, Some(9)),
            (7, Some(1)),
            (8, None),
        ];
        for room in (0..20_000).step_by(500) {
            let first = assembled(&came, room);
            for _ in 0..came.len() {
                came.rotate_left(1);
                assert_eq!(assembled(&came, room), first, "{room}");
                came.reverse();
                assert_eq!(assembled(&came, room), first, "{room}");
                came.reverse();
            }
        }
    }

    // spec: MSHM#finding-services
    #[test]
    fn what_is_left_out_is_dropped_before_the_search_ends() {
        let held = gathered(&[(1, Some(100_000))], ROOM).held();
        assert_eq!(held, 0, "too long on its own");
        let came: Vec<Came> = (1..=9).map(|n| (n, Some(1_000))).collect();
        let room = 1_000_000;
        let kept = assembled(&came, room).0.len();
        assert!(kept > 0 && kept < 9_000);
        assert_eq!(gathered(&came, room).held(), kept);
    }
}
