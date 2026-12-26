------------------------------- MODULE Secret -------------------------------
(* The stealth secret while meshes join, nodes are let in and operators rotate
   it, all at once. Two meshes each start with a secret of their own. A secret
   is a number and some bytes, here <<number, bytes>>, and the later of two is
   the one with the higher number, then the higher bytes.
   Left out: dormant nodes, which are allowed to end up needing a ticket.

   Run with TLC: java -cp tla2tools.jar tlc2.TLC -config Secret-merge.cfg Secret.tla
   Secret-number-only.cfg is meant to fail.

   spec: MCON#rotation, MJN#stealth-secrets-of-two-meshes *)
EXTENDS Naturals, FiniteSets
CONSTANTS MeshA, MeshB, New,   \* two meshes, and nodes not yet in either
          Rotations, WholeSecretReported
Nodes == MeshA \union MeshB \union New

VARIABLES cur, accepts, knows, heard, rotated, in
vars == <<cur, accepts, knows, heard, rotated, in>>

Later(s, t) == s[1] > t[1] \/ (s[1] = t[1] /\ s[2] > t[2])
Max(s, t) == IF Later(s, t) THEN s ELSE t
None == <<0, 0>>

Init == /\ cur = [n \in Nodes |-> IF n \in MeshA THEN <<1, 1>> ELSE IF n \in MeshB THEN <<1, 2>> ELSE None]
        /\ accepts = [n \in Nodes |-> {cur[n]} \ {None}]
        /\ knows = [n \in Nodes |-> IF n \in MeshA THEN MeshA ELSE IF n \in MeshB THEN MeshB ELSE {n}]
        /\ heard = [n \in Nodes |-> [m \in Nodes |-> IF m \in knows[n] THEN cur[n] ELSE None]]
        /\ rotated = 0
        /\ in = MeshA \union MeshB

\* Two nodes that are connected tell each other everything they know.
Exchange(x, y) ==
  LET s == Max(cur[x], cur[y])
      h == [m \in Nodes |-> IF m \in {x, y} THEN s ELSE Max(heard[x][m], heard[y][m])]
      both == {x, y}
  IN /\ cur' = [n \in Nodes |-> IF n \in both THEN s ELSE cur[n]]
     /\ accepts' = [n \in Nodes |-> IF n \in both THEN accepts[n] \union {s} ELSE accepts[n]]
     /\ knows' = [n \in Nodes |-> IF n \in both THEN knows[x] \union knows[y] ELSE knows[n]]
     /\ heard' = [n \in Nodes |-> IF n \in both THEN h ELSE heard[n]]
     /\ UNCHANGED rotated

CanMeet(x, y) == /\ x # y /\ (y \in knows[x] \/ x \in knows[y])
                 /\ accepts[x] \intersect accepts[y] # {}
Meet(x, y) == CanMeet(x, y) /\ Exchange(x, y) /\ UNCHANGED in
\* A ticket carries what is needed to connect, so any two servers can use one.
Ticket(x, y) == /\ x \in in /\ y \notin knows[x]
                /\ Exchange(x, y) /\ in' = in \union {y}
Rotate(x) == /\ rotated < Rotations /\ x \in in
             /\ \E b \in 1..2 :
                  LET s == <<cur[x][1] + 1, b>>
                  IN /\ cur' = [cur EXCEPT ![x] = s]
                     /\ accepts' = [accepts EXCEPT ![x] = @ \union {s}]
                     /\ heard' = [heard EXCEPT ![x][x] = s]
             /\ rotated' = rotated + 1
             /\ UNCHANGED <<knows, in>>
HasCurrent(x, m) == IF WholeSecretReported THEN ~Later(cur[x], heard[x][m])
                                           ELSE heard[x][m][1] >= cur[x][1]
Drop(x) == /\ Cardinality(accepts[x]) > 1
           /\ \A m \in knows[x] : HasCurrent(x, m)
           /\ accepts' = [accepts EXCEPT ![x] = {cur[x]}]
           /\ UNCHANGED <<cur, knows, heard, rotated, in>>
Next == \/ \E x, y \in Nodes : Meet(x, y) \/ Ticket(x, y)
        \/ \E x \in Nodes : Rotate(x) \/ Drop(x)
Spec == Init /\ [][Next]_vars

\* Everyone who has been let in can still be reached, through others if need be,
\* by whoever they have been joined to.
RECURSIVE Reach(_, _)
Reach(may, got) ==
  LET more == CHOOSE v \in {got \union {y \in Nodes : \E x \in got : <<x, y>> \in may}} : TRUE
  IN IF more = got THEN got ELSE Reach(may, more)
Met  == {p \in Nodes \X Nodes : p[2] \in knows[p[1]] \/ p[1] \in knows[p[2]]}
Open == {p \in Met : accepts[p[1]] \intersect accepts[p[2]] # {}}
NobodyStranded == \A n \in in : Reach(Met, {n}) = Reach(Open, {n})
=============================================================================
