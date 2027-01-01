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

/// The room there is for the lists of an answer that are yet to be written.
// spec: MSHM#long-lists
pub struct Room {
    left: usize,
    lists: usize,
}

impl Room {
    /// Room for so many lists, in an answer with nothing else in it that is
    /// long.
    pub fn for_lists(lists: usize) -> Self {
        Self::of(ROOM, lists)
    }

    pub fn of(bytes: usize, lists: usize) -> Self {
        Self { left: bytes, lists }
    }

    /// Write the next list, of entries that come in order of what matters. It
    /// can have an even share of what the ones before it have left.
    pub fn list<E, T: Serialize>(&mut self, entries: Vec<E>, write: impl Fn(E) -> T) -> Listed<T> {
        self.list_with(entries, |_| false, write)
    }

    /// Write the next list, leaving out no entry that was chosen while another
    /// has room. Each has its place by what matters all the same.
    // spec: MSHM#reviewing-a-removal
    pub fn list_with<E, T: Serialize>(
        &mut self,
        entries: Vec<E>,
        is_chosen: impl Fn(&E) -> bool,
        write: impl Fn(E) -> T,
    ) -> Listed<T> {
        let share = self.left / self.lists.max(1);
        self.lists = self.lists.saturating_sub(1);
        let all = entries.len();
        let (chosen, others): (Vec<_>, Vec<_>) = entries
            .into_iter()
            .enumerate()
            .partition(|(_, entry)| is_chosen(entry));
        let (mut kept, mut taken) = (Vec::new(), 0);
        for (place, entry) in chosen.into_iter().chain(others) {
            let entry = write(entry);
            let size = size(&entry);
            if taken + size > share {
                break;
            }
            taken += size;
            kept.push((place, entry));
        }
        self.left -= taken;
        kept.sort_by_key(|(place, _)| *place);
        Listed {
            unlisted: all - kept.len(),
            listed: kept.into_iter().map(|(_, entry)| entry).collect(),
        }
    }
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
        let numbered = |room: &mut Room| {
            let entries = entries().into_iter().enumerate().collect();
            room.list(entries, |(n, text): (usize, String)| (n, text))
        };
        let whole = numbered(&mut Room::for_lists(1));
        assert_eq!((whole.listed.len(), whole.unlisted), (50, 0));
        let cut = numbered(&mut Room::of(each * 11, 1));
        assert_eq!(cut.listed[..], whole.listed[..cut.listed.len()]);
        assert!((8..=11).contains(&cut.listed.len()));
        assert_eq!(cut.listed.len() + cut.unlisted, 50);
        assert_eq!(numbered(&mut Room::of(0, 1)).unlisted, 50);
    }

    // spec: MSHM#long-lists
    #[test]
    fn a_long_list_leaves_the_others_their_share() {
        let each = size(&"a");
        let mut room = Room::of(each * 30, 3);
        let mut list = |count| room.list(vec!["a"; count], |text| text);
        assert_eq!(list(1_000).listed.len(), 10);
        assert_eq!(list(2).listed.len(), 2);
        // What a short one leaves is there for the next.
        assert_eq!(list(1_000).listed.len(), 18);
    }

    // spec: MSHM#reviewing-a-removal
    #[test]
    fn what_was_chosen_is_left_out_last_and_keeps_its_place() {
        let each = size(&0);
        let mut room = Room::of(each * 4, 1);
        let is_chosen = |n: &u8| [0, 7, 8].contains(n);
        let cut = room.list_with((0..=9).collect(), is_chosen, |n| n);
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
        let mut room = Room::for_lists(3);
        let unread = room.list(nodes(), |node| node);
        let removed = room.list(nodes(), |node| Removed {
            removed_by: node.clone(),
            node,
            undone: false,
            trusted_after: false,
        });
        let admitted = room.list(nodes(), |node| Admitted {
            admitted_by: node.clone(),
            node,
            kept: false,
        });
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
