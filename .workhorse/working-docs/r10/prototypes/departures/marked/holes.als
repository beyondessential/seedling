/* What goes wrong with two other ways of doing it. Both checks are meant to fail.

   Run with Alloy 6: java -jar alloy.jar exec -f -c '*' holes.als */
open layers

// Here a copy of a copy names only the first original. A thief who signs something
// as a copy from another signer, and then leaves, has it outlast the revocation.
pred firstOnly[r, p: Node, o, e: Statement] {
  e.by = r and (some o.from implies e.from = o.from else e.from = p)
  e.admits = (o.admits & may[p]) - p - r and e.removes = (o.removes & may[p]) - Hosts - p and no e.revokes }
firstOriginal: check { all r, p: HostSigners, s: set Statement, b, x, e, v: Statement |
  (p in trusted[r, s] - r and no (b + x + e + v) & s and no s & by.p
    and b in words[r, s + b] + allWords[r, s + b] and b.by = p and p not in b.removes
    and x.by = p and x.removes = p and no x.admits + x.from
    and firstOnly[r, p, b, e]
    and v.by = r and v.removes = p and v.revokes = p and no v.admits + v.from)
  implies trusted[r, s] - p in trusted[r, s + b + x + e + v]
} for 5 Node, 5 Statement, 1 Int expect 1

// A stolen server lets in a phone, which acts and leaves. Revoking only the server
// leaves the phone's work standing, so the review has to offer the phone too.
// That revoking both is enough is revokedForGood in checks.als.
puppet: check { all r, p: HostSigners, z: DeviceSigners, s, es: set Statement, a, b, x, v: Statement |
  (p in trusted[r, s] - r and no (a + b + x + v) & s and no s & by.(p + z) and z not in s.admits + s.removes
    and a.by = p and a.admits = z and no a.removes + a.from
    and b.by = z and no b.from and z not in b.removes
    and x.by = z and x.removes = z and no x.admits + x.from
    and takesOver[r, z, s + a + b, es] and v not in es and x not in es
    and v.by = r and v.removes = p and v.revokes = p and no v.admits + v.from)
  implies trusted[r, s] - p in trusted[r, s + a + b + x + es + v]
} for 5 Node, 7 Statement, 1 Int expect 1
