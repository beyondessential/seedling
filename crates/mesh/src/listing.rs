//! Keeping an answer within the length that the runtime and its clients take,
//! whatever a peer has made up.

use grove::{
    id::NodeId,
    node::{Bearing, HeldRemoval, Node},
};
use seedling_protocol::REQUEST_LIMIT;
use serde::Serialize;

/// How many bytes the lists of an answer can come to. What is around them takes
/// the rest of what is accepted.
pub const ROOM: usize = REQUEST_LIMIT - (1 << 16);

/// What the name of a member and the punctuation around it come to, at the most,
/// for an entry of a list.
const AROUND: usize = 16;

/// How many bytes an entry of a list takes up.
pub fn size(of: &impl Serialize) -> usize {
    let written = serde_json::to_vec(of).expect("what an answer holds can be written");
    written.len() + AROUND
}

/// Those of a list that there was room for, and how many more there are.
#[derive(Debug, PartialEq, Eq)]
pub struct Listed<T> {
    pub listed: Vec<T>,
    pub unlisted: usize,
}

/// A list as far as there could be room for it, before it is known how much of
/// the answer it can have.
// spec: MSHM#long-lists
pub struct Long<T> {
    /// Each with its place and how many bytes it takes up, the last ones to be
    /// left out coming first.
    entries: Vec<(usize, usize, T)>,
    all: usize,
    /// How many bytes it takes up, or more than an answer has room for.
    pub size: usize,
}

impl<T: Serialize> Long<T> {
    /// A list of entries that come in order of what matters.
    pub fn of<E>(entries: Vec<E>, write: impl Fn(E) -> T) -> Self {
        Self::choosing(entries, |_| false, write)
    }

    /// The same, leaving out no entry that was chosen while another has room. Each
    /// has its place by what matters all the same.
    // spec: MSHM#reviewing-a-removal
    pub fn choosing<E>(
        entries: Vec<E>,
        is_chosen: impl Fn(&E) -> bool,
        write: impl Fn(E) -> T,
    ) -> Self {
        let all = entries.len();
        let (chosen, others): (Vec<_>, Vec<_>) = entries
            .into_iter()
            .enumerate()
            .partition(|(_, entry)| is_chosen(entry));
        let (mut written, mut taken) = (Vec::new(), 0);
        for (place, entry) in chosen.into_iter().chain(others) {
            if taken > ROOM {
                break;
            }
            let entry = write(entry);
            let size = size(&entry);
            taken += size;
            written.push((place, size, entry));
        }
        Self {
            entries: written,
            all,
            size: taken,
        }
    }

    /// What of it there is room for in so many bytes.
    pub fn within(self, room: usize) -> Listed<T> {
        let mut taken = 0;
        let fits = self.entries.into_iter().take_while(|(_, size, _)| {
            taken += size;
            taken <= room
        });
        let mut kept: Vec<_> = fits.collect();
        kept.sort_by_key(|(place, ..)| *place);
        Listed {
            unlisted: self.all - kept.len(),
            listed: kept.into_iter().map(|(.., entry)| entry).collect(),
        }
    }
}

/// How many bytes a node ID takes up in a list, whichever it is.
const ID_SIZE: usize = 2 * NodeId::LEN + 2 + AROUND;

/// How many bytes a list of so many node IDs takes up.
pub fn size_of_ids(count: usize) -> usize {
    count * ID_SIZE
}

/// What there is room for of some node IDs in so many bytes, with no more than
/// that written. They come in order of what matters.
// spec: MSHM#long-lists
pub fn ids_within(nodes: &[NodeId], room: usize) -> Listed<String> {
    let listed = &nodes[..nodes.len().min(room / ID_SIZE)];
    Listed {
        unlisted: nodes.len() - listed.len(),
        listed: listed.iter().map(NodeId::to_string).collect(),
    }
}

/// How many bytes each of these lists can have, given how many it takes up. None
/// has less than that while another has more than an even share.
// spec: MSHM#long-lists
pub fn shares<S: AsMut<[usize]>>(mut room: usize, mut sizes: S) -> S {
    let mut shortest_first: Vec<_> = sizes.as_mut().iter_mut().collect();
    shortest_first.sort();
    let mut lists = shortest_first.len();
    for size in shortest_first {
        *size = (*size).min(room / lists);
        room -= *size;
        lists -= 1;
    }
    sizes
}

fn is_host(of: &Bearing) -> bool {
    of.node_type.is_some_and(|known| known.host)
}

/// Put the entries in order of what `key` makes of each and its node, and then by
/// node ID.
fn in_order<E, K: Ord>(
    node: &Node,
    entries: &mut [E],
    id: impl Fn(&E) -> NodeId,
    key: impl Fn(&E, Bearing) -> K,
) {
    if entries.len() < 2 {
        return;
    }
    let of = node.bearings(entries.iter().map(&id));
    entries.sort_by_cached_key(|entry| {
        let id = id(entry);
        (key(entry, of[&id]), id)
    });
}

/// Put the nodes first that matter most to an operator, and last those that
/// anybody could have made up who holds the key of a device.
// spec: MSHM#long-lists
pub fn by_weight<E>(node: &Node, entries: &mut [E], id: impl Fn(&E) -> NodeId) {
    in_order(node, entries, id, |_, of| match of {
        of if of.trusted && is_host(&of) => 0,
        Bearing { by_host: true, .. } => 1,
        Bearing { met: true, .. } => 2,
        _ => 3,
    });
}

/// Put those first that nobody can have made up, and of those the ones whose
/// removal takes the most with it.
// spec: MSHM#reviewing-a-removal
pub fn for_review<E>(node: &Node, entries: &mut [E], id: impl Fn(&E) -> NodeId) {
    in_order(node, entries, id, |_, of| {
        let is_signer = of.node_type.is_some_and(|known| known.signer);
        (!of.by_host, !is_signer, !is_host(&of), !of.met)
    });
}

// spec: MSHM#listing-removals
pub fn of_removals(node: &Node, held: &mut [HeldRemoval]) {
    let key = |held: &HeldRemoval, of: Bearing| (held.state, !of.by_host, !is_host(&of), !of.met);
    in_order(node, held, |held| held.node, key);
}

#[cfg(test)]
mod tests {
    use grove::address::{Description, MeshName};
    use seedling_protocol::mesh::{Admitted, NodeSummary, NodeType, Removed, Review};

    use super::*;

    // spec: MSHM#long-lists
    #[test]
    fn a_long_list_keeps_what_comes_first_and_counts_the_rest() {
        let entries = || vec!["a".repeat(100); 50];
        let each = size(&entries()[0]);
        let numbered = |room| {
            let entries = entries().into_iter().enumerate().collect();
            Long::of(entries, |(n, text): (usize, String)| (n, text)).within(room)
        };
        let whole = numbered(ROOM);
        assert_eq!((whole.listed.len(), whole.unlisted), (50, 0));
        let cut = numbered(each * 11);
        assert_eq!(cut.listed[..], whole.listed[..cut.listed.len()]);
        assert!((8..=11).contains(&cut.listed.len()));
        assert_eq!(cut.listed.len() + cut.unlisted, 50);
        assert_eq!(numbered(0).unlisted, 50);
    }

    // spec: MSHM#long-lists
    #[test]
    fn a_list_of_node_ids_has_all_that_there_is_room_for() {
        let nodes = [0, 9, 0xff].map(|byte| NodeId::from_bytes([byte; NodeId::LEN]));
        let whole = size_of_ids(nodes.len());
        for room in 0..=whole {
            let written = Long::of(nodes.to_vec(), |node| node.to_string());
            assert_eq!(written.size, whole);
            assert_eq!(ids_within(&nodes, room), written.within(room), "{room}");
        }
        assert_eq!(ids_within(&nodes, whole).unlisted, 0);
    }

    // spec: MSHM#long-lists
    #[test]
    fn a_long_list_leaves_the_others_their_share() {
        assert_eq!(shares(30, [1_000, 2, 1_000]), [14, 2, 14]);
        assert_eq!(shares(30, [1_000, 1_000, 1_000]), [10, 10, 10]);
        // None is cut that there is room for, wherever it comes.
        assert_eq!(shares(30, [20, 0, 10]), [20, 0, 10]);
        assert_eq!(shares(30, [1_000, 0, 0]), [30, 0, 0]);
        assert!(shares(30, Vec::new()).is_empty());
    }

    // spec: MSHM#reviewing-a-removal
    #[test]
    fn what_was_chosen_is_left_out_last_and_keeps_its_place() {
        let is_chosen = |n: &u8| [0, 7, 8].contains(n);
        let list = Long::choosing((0..=9).collect(), is_chosen, |n| n);
        let cut = list.within(size(&0) * 4);
        assert_eq!(cut.listed, [0, 1, 7, 8]);
        assert_eq!(cut.unlisted, 6);
    }

    // spec: MSHM#long-lists
    #[test]
    fn an_answer_of_the_longest_entries_is_within_what_is_accepted() {
        // As long as it can be, with what takes the most bytes to write.
        let longest = NodeSummary {
            node_id: "f".repeat(2 * NodeId::LEN),
            mesh_name: MeshName::of(NodeId::from_bytes([0; NodeId::LEN])).to_string(),
            description: Some("\"".repeat(64)),
            node_type: Some(NodeType::DeviceMember),
            dormant: false,
        };
        assert!(
            longest
                .description
                .as_ref()
                .unwrap()
                .parse::<Description>()
                .is_ok()
        );
        let nodes = || vec![longest.clone(); 50_000];
        let unread = Long::of(nodes(), |node| node);
        let removed = Long::of(nodes(), |node| Removed {
            removed_by: node.clone(),
            node,
            undone: false,
            trusted_after: false,
        });
        let admitted = Long::of(nodes(), |node| Admitted {
            admitted_by: node.clone(),
            node,
            kept: false,
        });
        let [for_unread, for_removed, for_admitted] =
            shares(ROOM, [unread.size, removed.size, admitted.size]);
        let unread = unread.within(for_unread);
        let removed = removed.within(for_removed);
        let admitted = admitted.within(for_admitted);
        for kept in [
            unread.listed.len(),
            removed.listed.len(),
            admitted.listed.len(),
        ] {
            assert!(kept > 1_500, "{kept}");
        }
        let written = serde_json::to_vec(&Review {
            review: "f".repeat(64),
            node: longest.clone(),
            node_is_unread: false,
            unread: unread.listed,
            unread_unlisted: unread.unlisted,
            admitted: admitted.listed,
            admitted_unlisted: admitted.unlisted,
            removed: removed.listed,
            removed_unlisted: removed.unlisted,
        });
        let length = written.unwrap().len();
        assert!(
            (REQUEST_LIMIT * 9 / 10..REQUEST_LIMIT - 1_000).contains(&length),
            "{length}"
        );
    }
}
