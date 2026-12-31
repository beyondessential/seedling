/* The attack, under the rules in crates/grove/models/layers.als, which has to be
   copied beside this file to run it. Both checks are meant to fail: what a stolen
   signer removed can't be undone once it has left.

   Run with Alloy 6: java -jar alloy.jar exec -f -c '*' attack.als */
open layers
fun didAdmit[r, p: Node, s: set Statement]: set Node {
  p in words[r, s].by + signers[r, s]
    implies ((s & by.p).admits & trusted[r, s] & (p in DeviceSigners implies DeviceMembers else Node)) - p else none }
fun didRemove[r, p: Node, s: set Statement]: set Node {
  p in (hosts[r, s] & HostSigners) + signers[r, s]
    implies ((s & by.p).removes & (p in DeviceSigners implies DeviceMembers else DeviceSigners + DeviceMembers)) - p else none }
// s: before. b: the thief's word. x: the departure. e: r takes over. v: r revokes p.
pred stolen[r, p: Node, s: set Statement, b, x, e, v: Statement] {
  r in HostSigners and p in trusted[r, s] - r and p in HostSigners + DeviceSigners
  no s & by.p and no (b + x + e + v) & s and b != x and b != e and b != v and x != e and x != v and e != v
  b.by = p and p not in b.removes and x.by = p and x.removes = p and no x.admits
  e.by = r and e.admits = didAdmit[r, p, s + b] and e.removes = didRemove[r, p, s + b]
  v.by = r and v.removes = p and no v.admits }
phone: check { all r, p: Node, s: set Statement, b, x, e, v: Statement |
  (p in DeviceSigners and stolen[r, p, s, b, x, e, v]) implies trusted[r, s] - p in trusted[r, s + b + x + e + v]
} for 4 Node, 5 Statement, 1 Int expect 1
server: check { all r, p: Node, s: set Statement, b, x, e, v: Statement |
  (p in HostSigners and stolen[r, p, s, b, x, e, v]) implies trusted[r, s] - p in trusted[r, s + b + x + e + v]
} for 4 Node, 5 Statement, 1 Int expect 1
