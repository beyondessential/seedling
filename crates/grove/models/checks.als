/* What the rules in `layers.als` have to give. A `check` that finds nothing has
   passed, for every set of statements up to the size it names. The same checks
   also pass with one more node and one or two more statements.

   Run with Alloy 6: java -jar alloy.jar exec -f -c '*' checks.als

   spec: MTRU#trusted-nodes, MTRU#taking-over, MTRU#removing-a-host-node, MJN#joining-two-hosts */
open layers

// Whoever holds the key of a server this host removed changes nothing here,
// whatever they sign and whenever it arrives.
thiefServer: check {
  all r: HostSigners, p: Hosts - r, s, t: set Statement |
    (s in t and (t - s).by in p and p in ownRemovals[r, s]
      and no (t - s) & by.r)
    implies trusted[r, s] = trusted[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0

// The same for a signer's phone that any trusted server has removed.
thiefPhone: check {
  all r: HostSigners, p: DeviceSigners, s, t: set Statement |
    (s in t and (t - s).by in p and p in words[r, s].removes)
    implies trusted[r, s] = trusted[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0

// Before anybody has noticed, a stolen phone can't touch a server or a signer.
phoneReach: check {
  all r: HostSigners, p: DeviceSigners, s, t: set Statement |
    (s in t and (t - s).by in p and all x: t - s | p not in x.removes)
    implies hosts[r, s] = hosts[r, t] and signers[r, s] = signers[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0

// Before anybody has noticed, a stolen server can cut no server off from another.
serverReach: check {
  all r: HostSigners, p: Hosts - r, s, t: set Statement |
    (s in t and (t - s).by in p and p not in (t - s).removes)
      implies hosts[r, s] - p in hosts[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0

// Nothing anyone else signs brings back a server this host has removed.
notBroughtBack: check {
  all r: HostSigners, p: Hosts - r, s, t: set Statement |
    (s in t and p in ownRemovals[r, s]) implies p not in trusted[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0

/* Removing a signer and keeping what it did: the statement that removes it takes
   over each of its admissions and removals that counted. */
fun didAdmit[r, p: Node, s: set Statement]: set Node {
  p in words[r, s].by + signers[r, s]
    implies ((s & by.p).admits & trusted[r, s]
      & (p in DeviceSigners implies DeviceMembers else Node)) - p
    else none
}
fun didRemove[r, p: Node, s: set Statement]: set Node {
  p in (hosts[r, s] & HostSigners) + signers[r, s]
    implies ((s & by.p).removes
      & (p in DeviceSigners implies DeviceMembers else DeviceSigners + DeviceMembers)) - p
    else none
}
pred takesOver[r, p: Node, s: set Statement, e: Statement] {
  e not in s and e.by = r
  e.removes = p + didRemove[r, p, s]
  e.admits = didAdmit[r, p, s]
}
replaced: check {
  all r: HostSigners, p: Node - r, s: set Statement, e: Statement |
    (p in trusted[r, s] and takesOver[r, p, s, e])
    implies trusted[r, s + e] = trusted[r, s] - p
} for 5 Node, 4 Statement, 1 Int expect 0

// The same phone's removal as another server sees it, which takes over
// what the phone did for itself.
othersKeep: check {
  all disj q, r: HostSigners, p: DeviceSigners, s: set Statement, e, f: Statement |
    (q in hosts[r, s] and r in hosts[q, s] and p in trusted[r, s] & trusted[q, s]
      and takesOver[r, p, s, e] and takesOver[q, p, s, f] and f != e)
    implies trusted[q, s + e + f] = trusted[q, s] - p
} for 5 Node, 5 Statement, 1 Int expect 0

// When a node leaves, each host that trusted it keeps in the same way what it
// had done, without anyone asking, and nothing else changes.
leaves: check {
  all r: HostSigners, p: Node - r, s: set Statement, x, e: Statement |
    (p in trusted[r, s] and p not in left[s]
      and x not in s and x.by = p and x.removes = p and no x.admits
      and takesOver[r, p, s, e])
    implies trusted[r, s + x + e] = trusted[r, s] - p
} for 5 Node, 5 Statement, 1 Int expect 0

// Two servers that trust each other, hold the same statements and have removed
// the same servers trust the same nodes.
agree: check {
  all disj q, r: HostSigners, s: set Statement |
    (q in hosts[r, s] and r in hosts[q, s] and ownRemovals[r, s] & Hosts = ownRemovals[q, s] & Hosts)
    implies trusted[r, s] = trusted[q, s]
} for 5 Node, 4 Statement, 1 Int expect 0

// Joining two meshes of any size is one server on each side admitting the other.
merge: check {
  all disj q, r: HostSigners, s: set Statement, x, y: Statement |
    (x.by = q and x.admits = r and no x.removes and y.by = r and y.admits = q and no y.removes
      and no (ownRemovals[q, s] + ownRemovals[r, s] + left[s]) & Hosts)
    implies trusted[r, s + x + y] = trusted[q, s + x + y]
      and hosts[q, s] + hosts[r, s] in hosts[r, s + x + y]
} for 5 Node, 5 Statement, 1 Int expect 0

// The checks above mean nothing if the rules let nobody in, so this has to exist.
somethingHappens: run {
  some r: HostSigners, s: set Statement | some signers[r, s] and some members[r, s]
    and #hosts[r, s] > 1 and some s.removes
} for 6 Node, 4 Statement, 4 Int expect 1
