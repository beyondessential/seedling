/* The Mesh trust spec's rules (MTRU), as one node judges them from the statements it
   holds. There is one kind of statement. It admits nodes, removes nodes, or
   does both, and counts for as long as its signer is trusted.

   Who is trusted is worked out in three layers, each from the one above it:

     hosts     let in by a host signer already in the layer, starting from the
               judging host itself, except those that it has itself removed
     signers   device signers let in by a host signer in the layer above, except
               those that one of them has removed
     members   devices let in by a signer in the layers above, except those that
               one of them has removed

   Nobody can remove what they could not admit, so no layer depends on itself.

   Left out: the year limit, dormancy, and which servers a phone trusts (Phone.tla).

   spec: MTRU#trusted-nodes, MTRU#removing-a-node */
abstract sig Bool {}
one sig True, False extends Bool {}

sig Node { host: one Bool, signer: one Bool }
fun Hosts: set Node { host.True }
fun HostSigners: set Node { host.True & signer.True }
fun DeviceSigners: set Node { host.False & signer.True }
fun DeviceMembers: set Node { host.False & signer.False }

sig Statement { by: one Node, admits, removes: set Node }

// Everything below takes the set of statements held, so that two sets compare.
fun ownRemovals[r: Node, s: set Statement]: set Node { (s & by.r).removes }

// A node that removes itself has left, and everyone takes its word for it.
fun left[s: set Statement]: set Node { { n: Node | some x: s | x.by = n and n in x.removes } }

fun letIn[r: Node, s: set Statement]: Node -> Node {
  { a, b: Node | (a = r or a in HostSigners) and b in Hosts
      and b not in ownRemovals[r, s] + left[s] - r
      and some x: s | x.by = a and b in x.admits }
}
fun hosts[r: Node, s: set Statement]: set Node { r.*(letIn[r, s]) }

// Whose word counts beyond the hosts. A host member's own counts for itself.
fun words[r: Node, s: set Statement]: set Statement {
  s & by.(hosts[r, s] & (HostSigners + r))
}
fun signers[r: Node, s: set Statement]: set Node {
  (words[r, s].admits & DeviceSigners) - words[r, s].removes - left[s]
}
fun allWords[r: Node, s: set Statement]: set Statement {
  words[r, s] + (s & by.(signers[r, s]))
}
fun members[r: Node, s: set Statement]: set Node {
  (allWords[r, s].admits & DeviceMembers) - allWords[r, s].removes - left[s]
}
fun trusted[r: Node, s: set Statement]: set Node {
  hosts[r, s] + signers[r, s] + members[r, s]
}
