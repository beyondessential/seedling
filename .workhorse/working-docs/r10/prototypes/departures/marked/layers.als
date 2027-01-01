/* The Mesh trust spec's rules (MTRU) with marked copies, as one node judges them from
   the statements it holds. Made from crates/grove/models/layers.als.

   When a server takes over from a signer, what it signs says on whose word it
   stands: the signer it took over from, and everyone that signer's own statement
   stood on. It counts while none of those is revoked, and only as far as each of
   them could have gone.

   A statement here stands on one set of signers as a whole. In the message, one
   statement can hold several groups, each with its own.

   Left out: the year limit, dormancy, and which servers a phone trusts (Phone.tla). */
abstract sig Bool {}
one sig True, False extends Bool {}

sig Node { host: one Bool, signer: one Bool }
fun Hosts: set Node { host.True }
fun HostSigners: set Node { host.True & signer.True }
fun DeviceSigners: set Node { host.False & signer.True }
fun DeviceMembers: set Node { host.False & signer.False }
fun Signers: set Node { signer.True }

// revokes: which of the signers it removes had their key in other hands.
sig Statement { by: one Node, admits, removes, revokes, from: set Node }
fact { all x: Statement | x.revokes in x.removes & Signers }

fun plain[s: set Statement]: set Statement { { x: s | no x.from } }

// A server is removed only by an operator's own word, never by a copy.
fun ownRemovals[r: Node, s: set Statement]: set Node { (plain[s] & by.r).removes }
fun ownRevoked[r: Node, s: set Statement]: set Node { (plain[s] & by.r).revokes }

// A node that removes itself has left, and everyone takes its word for it.
fun left[s: set Statement]: set Node { { n: Node | some x: plain[s] | x.by = n and n in x.removes } }

// What can speak of servers and signers: plain words, and copies that stand on
// servers alone, none of them revoked here.
fun standing[r: Node, s: set Statement]: set Statement {
  { x: s | x.from in HostSigners - ownRevoked[r, s] } }

fun letIn[r: Node, s: set Statement]: Node -> Node {
  { a, b: Node | (a = r or a in HostSigners) and b in Hosts
      and b not in ownRemovals[r, s] + left[s] - r
      and some x: standing[r, s] | x.by = a and b in x.admits }
}
fun hosts[r: Node, s: set Statement]: set Node { r.*(letIn[r, s]) }

fun words[r: Node, s: set Statement]: set Statement {
  standing[r, s] & by.(hosts[r, s] & (HostSigners + r)) }
fun signers[r: Node, s: set Statement]: set Node {
  (words[r, s].admits & DeviceSigners) - words[r, s].removes - left[s] }

// Every signer that this node goes by the revocation of.
fun revoked[r: Node, s: set Statement]: set Node {
  (ownRevoked[r, s] & Hosts) + (words[r, s].revokes & DeviceSigners) }

// What can speak of device members: copies may stand on phones as well.
fun allWords[r: Node, s: set Statement]: set Statement {
  { x: s | x.by in (hosts[r, s] & (HostSigners + r)) + signers[r, s]
      and x.from in Signers - revoked[r, s] } }
fun members[r: Node, s: set Statement]: set Node {
  (allWords[r, s].admits & DeviceMembers) - allWords[r, s].removes - left[s] }
fun trusted[r: Node, s: set Statement]: set Node { hosts[r, s] + signers[r, s] + members[r, s] }

/* Taking over from p, as far as it counted for r: one copy for each set of signers
   that p's statements stood on, with p added to it. */
fun may[p: Node]: set Node { p in DeviceSigners implies DeviceMembers else Node }
fun counted[r, p: Node, s: set Statement]: set Statement {
  (words[r, s] + allWords[r, s]) & by.p }
fun group[r, p: Node, s: set Statement, f: set Node]: set Statement {
  { o: counted[r, p, s] | o.from = f } }
pred copyOf[r, p: Node, s: set Statement, f: set Node, e: Statement] {
  e.by = r and e.from = f + p
  e.admits = (group[r, p, s, f].admits & trusted[r, s] & may[p]) - p - r
  e.removes = (group[r, p, s, f].removes & may[p]) - Hosts - p
  e.revokes = (group[r, p, s, f].revokes & may[p]) - Hosts - p
}
pred takesOver[r, p: Node, s, es: set Statement] {
  no es & s
  all e: es | some o: counted[r, p, s] | copyOf[r, p, s, o.from, e]
  all o: counted[r, p, s] | some e: es | copyOf[r, p, s, o.from, e]
}
