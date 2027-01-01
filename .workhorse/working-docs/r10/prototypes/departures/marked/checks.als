/* What the rules in layers.als have to give. Every check is meant to pass, and the
   runs to find something.

   Run with Alloy 6: java -jar alloy.jar exec -f -c '*' checks.als */
open layers

// Once signers are revoked, nothing they signed changes anything, nor does any copy
// that stands on their word, whoever made it, however many copies deep, and in
// whatever order it all came. Left or not, and whatever they claimed to stand on.
revokedForGood: check { all r: HostSigners, P: set Node - r, s, t: set Statement |
  (s in t and P in revoked[r, s] and all x: t - s | x.by in P or some x.from & P)
  implies trusted[r, s] = trusted[r, t]
} for 5 Node, 5 Statement, 1 Int expect 0

// A signer that was retired: its key can do nothing more.
retiredKey: check { all r: HostSigners, p: Node - r, s, t: set Statement |
  (s in t and (t - s).by in p and p in (ownRemovals[r, s] & Hosts) + (words[r, s].removes & DeviceSigners))
  implies trusted[r, s] = trusted[r, t]
} for 5 Node, 5 Statement, 1 Int expect 0
// Nor can that of one that left.
leftKey: check { all r: HostSigners, p: Node - r, s, t: set Statement |
  (s in t and (t - s).by in p and p in left[s]) implies trusted[r, s] = trusted[r, t]
} for 5 Node, 5 Statement, 1 Int expect 0

// When a signer leaves, nothing changes but that it has gone.
leaves: check { all r: HostSigners, p: Node - r, s, es: set Statement, x: Statement |
  (p in trusted[r, s] and x not in s + es and x.by = p and x.removes = p and no x.admits + x.from + x.revokes
    and takesOver[r, p, s, es])
  implies trusted[r, s + x + es] = trusted[r, s] - p
} for 5 Node, 6 Statement, 1 Int expect 0
// The same where it is retired.
retired: check { all r: HostSigners, p: Node - r, s, es: set Statement, x: Statement |
  (p in trusted[r, s] and x not in s + es and x.by = r and x.removes = p and no x.admits + x.from + x.revokes
    and takesOver[r, p, s, es])
  implies trusted[r, s + x + es] = trusted[r, s] - p
} for 5 Node, 6 Statement, 1 Int expect 0
// And for another server that hears of a phone being retired.
othersKeep: check { all disj q, r: HostSigners, p: DeviceSigners, s, es, fs: set Statement, x: Statement |
  (q in hosts[r, s] and r in hosts[q, s] and p in trusted[r, s] & trusted[q, s]
    and x not in s + es + fs and x.by = r and x.removes = p and no x.admits + x.from + x.revokes
    and takesOver[r, p, s, es] and takesOver[q, p, s, fs])
  implies trusted[q, s + x + es + fs] = trusted[q, s] - p
} for 5 Node, 6 Statement, 1 Int expect 0

// What is also said without the revoked signer goes on counting.
otherWord: check { all r: HostSigners, p: Node - r, n: DeviceMembers, s: set Statement, v: Statement |
  (v not in s and v.by = r and v.removes = p and v.revokes = p and no v.admits + v.from
    and p in DeviceSigners
    and some x: allWords[r, s] | n in x.removes and x.by != p and p not in x.from)
  implies n not in trusted[r, s + v]
} for 5 Node, 5 Statement, 1 Int expect 0

phoneReach: check { all r: HostSigners, p: DeviceSigners, s, t: set Statement |
  (s in t and (t - s).by in p and all x: t - s | p not in x.removes)
  implies hosts[r, s] = hosts[r, t] and signers[r, s] = signers[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0
serverReach: check { all r: HostSigners, p: Hosts - r, s, t: set Statement |
  (s in t and (t - s).by in p and p not in (t - s).removes) implies hosts[r, s] - p in hosts[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0
notBroughtBack: check { all r: HostSigners, p: Hosts - r, s, t: set Statement |
  (s in t and p in ownRemovals[r, s]) implies p not in trusted[r, t]
} for 5 Node, 4 Statement, 1 Int expect 0
agree: check { all disj q, r: HostSigners, s: set Statement |
  (q in hosts[r, s] and r in hosts[q, s] and ownRemovals[r, s] & Hosts = ownRemovals[q, s] & Hosts
    and ownRevoked[r, s] & Hosts = ownRevoked[q, s] & Hosts)
  implies trusted[r, s] = trusted[q, s]
} for 5 Node, 5 Statement, 1 Int expect 0
merge: check { all disj q, r: HostSigners, s: set Statement, x, y: Statement |
  (x.by = q and x.admits = r and no x.removes + x.from and y.by = r and y.admits = q and no y.removes + y.from
    and no (ownRemovals[q, s] + ownRemovals[r, s] + left[s]) & Hosts)
  implies trusted[r, s + x + y] = trusted[q, s + x + y] and hosts[q, s] + hosts[r, s] in hosts[r, s + x + y]
} for 5 Node, 5 Statement, 1 Int expect 0

// The checks mean nothing if this can't happen: a copy of a copy that does something.
somethingHappens: run { some r, p: HostSigners, z: DeviceSigners, s, es: set Statement, x: Statement |
  p != r and p in trusted[r, s] and x not in s + es and x.by = p and x.removes = p and no x.admits + x.from
    and takesOver[r, p, s, es] and some e: es | z + p = e.from and some e.admits & trusted[r, s + x + es]
} for 5 Node, 6 Statement, 1 Int expect 1
