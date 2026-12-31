/* What the changed rules in layers2.als have to give when a signer leaves.
   Every check is meant to pass, and the run to find something.

   Run with Alloy 6: java -jar alloy.jar exec -f -c '*' departures.als */
open layers2
fun may[p: Node]: set Node { p in DeviceSigners implies DeviceMembers else Node }
fun didAdmit[r, p: Node, s: set Statement]: set Node {
  p in words[r, s].by + signers[r, s]
    implies ((s & by.p).admits & (trusted[r, s] + gone[r, s]) & may[p]) - p else none }
fun didRemove[r, p: Node, s: set Statement]: set Node {
  p in (hosts[r, s] & HostSigners) + signers[r, s] + gone[r, s]
    implies ((s & by.p).removes & (may[p] - Hosts)) - p else none }
pred stolen[r, p: Node, s: set Statement, b, x, e, v: Statement] {
  r in HostSigners and p in trusted[r, s] - r and p in HostSigners + DeviceSigners
  no s & by.p and no (b + x + e + v) & s
  b != x and b != e and b != v and x != e and x != v and e != v
  b.by = p and p not in b.removes and x.by = p and x.removes = p and no x.admits
  e.by = r and e.admits = didAdmit[r, p, s + b] and no e.removes
  v.by = r and v.removes = p + (e.admits - trusted[r, s] - gone[r, s]) and no v.admits }

leftPhone: check { all r: HostSigners, p: DeviceSigners, s, t: set Statement |
  (s in t and (t - s).by in p and p in left[s]) implies
    trusted[r, t] in trusted[r, s] and hosts[r, t] + signers[r, t] = hosts[r, s] + signers[r, s]
} for 5 Node, 4 Statement, 1 Int expect 0
// A server that left can still remove a phone, which brings back only what that phone removed.
leftServer: check { all r: HostSigners, p: HostSigners - r, s, t: set Statement |
  (s in t and (t - s).by in p and p in left[s]) implies
    hosts[r, t] = hosts[r, s] and signers[r, t] in signers[r, s]
    and (members[r, t] - members[r, s]) in (s & by.(signers[r, s] + goneSigners[r, s])).removes
} for 5 Node, 4 Statement, 1 Int expect 0
undoneTwoHosts: check { all r, p: Node, disj q: Node, s: set Statement, b, x, e, v, f: Statement |
  (stolen[r, p, s, b, x, e, v] and q in HostSigners - r - p and q in hosts[r, s] and r in hosts[q, s] and p in trusted[q, s]
    and f not in s + b + x + e + v and f.by = q and f.admits = didAdmit[q, p, s + b] and no f.removes
    and v.removes = p + ((e + f).admits - trusted[r, s] - gone[r, s]))
  implies trusted[r, s + b + x + e + v + f] = trusted[r, s] - p
} for 5 Node, 7 Statement, 1 Int expect 0
undone: check { all r, p: Node, s: set Statement, b, x, e, v: Statement |
  stolen[r, p, s, b, x, e, v] implies trusted[r, s + b + x + e + v] = trusted[r, s] - p
} for 6 Node, 7 Statement, 1 Int expect 0
notEmpty: run { some r, p: Node, s: set Statement, b, x, e, v: Statement |
  stolen[r, p, s, b, x, e, v] and some b.removes & members[r, s] and some b.admits - trusted[r, s]
  and p in HostSigners and some s } for 5 Node, 7 Statement, 1 Int expect 1
leaves: check { all r: HostSigners, p: Node - r, s: set Statement, x, e: Statement |
  (p in trusted[r, s] and p not in left[s] and x not in s and x.by = p and x.removes = p and no x.admits
    and e not in s and e != x and e.by = r and no e.removes and e.admits = didAdmit[r, p, s])
  implies trusted[r, s + x + e] = trusted[r, s] - p
} for 5 Node, 5 Statement, 1 Int expect 0

retired: check { all r: HostSigners, p: Node - r, s: set Statement, e: Statement |
  (p in trusted[r, s] + gone[r, s] and e not in s and e.by = r
    and e.removes = p + didRemove[r, p, s] and e.admits = didAdmit[r, p, s])
  implies trusted[r, s + e] = trusted[r, s] - p
} for 5 Node, 4 Statement, 1 Int expect 0

thiefServer: check { all r: HostSigners, p: Hosts - r, s, t: set Statement |
  (s in t and (t - s).by in p and p in ownRemovals[r, s]) implies trusted[r, s] = trusted[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0

thiefPhone: check { all r: HostSigners, p: DeviceSigners, s, t: set Statement |
  (s in t and (t - s).by in p and p in words[r, s].removes) implies trusted[r, s] = trusted[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0

agree: check { all disj q, r: HostSigners, s: set Statement |
  (q in hosts[r, s] and r in hosts[q, s] and ownRemovals[r, s] & Hosts = ownRemovals[q, s] & Hosts)
  implies trusted[r, s] = trusted[q, s]
} for 5 Node, 4 Statement, 1 Int expect 0
