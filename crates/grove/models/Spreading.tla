----------------------------- MODULE Spreading -----------------------------
(* Statements spreading between servers in any order, with servers cut off,
   replaced and restored from snapshots. The trust rules are those of
   layers.als. A step that takes something over does so in the same step that
   brings the news, as a server would before it acts on it.

   Run with TLC: java -cp tla2tools.jar tlc2.TLC -config Spreading-late.cfg Spreading.tla
   In the snapshot and stolen runs, Kept isn't checked, since a server put back
   in time or a thief does lose people their trust.

   spec: MTRU#trusted-nodes, MTRU#taking-over, MTRU#retired-and-revoked-signers *)
EXTENDS Naturals, FiniteSets

CONSTANTS Thieves,        \* nodes whose key somebody else holds, who sign what they like
          HostSigners, DeviceSigners, DeviceMembers,
          Retirable,      \* the nodes that operators may remove, keeping what they did
          MaxStatements,  \* how many statements are signed after the start
          Restores        \* how many times a server is put back to its snapshot

Hosts   == HostSigners
Devices == DeviceSigners \union DeviceMembers
Nodes   == Hosts \union Devices

VARIABLES held,     \* held[h]: the statements each server holds
          view,     \* view[h]: what the rules make of them
          saved,    \* saved[h]: its snapshot
          signed,   \* every statement signed since the start
          meant,    \* nodes that somebody meant to remove
          restores
vars == <<held, view, saved, signed, meant, restores>>

\* What the rules give, for a server r holding the statements s ---------------
Left(s) == {x.by : x \in {y \in s : y.by \in y.removes}}
Own(r, s) == UNION {x.removes : x \in {y \in s : y.by = r}}

By(s, who) == {x \in s : x.by \in who}
Admits(s)  == UNION {x.admits : x \in s}
Removes(s) == UNION {x.removes : x \in s}

RECURSIVE Closure(_, _, _)
Closure(may, s, got) ==
  LET more == CHOOSE v \in {got \union (Admits(By(s, got)) \intersect may)} : TRUE
  IN IF more = got THEN got ELSE Closure(may, s, more)

View(r, s) ==
  LET left == Left(s)
      own  == Own(r, s)
      hs   == Closure(Hosts \ (left \union own), s, {r})
      hw   == By(s, hs)
      ss   == ((Admits(hw) \intersect DeviceSigners) \ Removes(hw)) \ left
      aw   == By(s, hs \union ss)
      ms   == ((Admits(aw) \intersect DeviceMembers) \ Removes(aw)) \ left
  IN [trusted |-> hs \union ss \union ms,
      signers |-> ss,
      removed |-> (own \intersect Hosts) \union (Removes(hw) \intersect DeviceSigners)
                    \union (Removes(aw) \intersect DeviceMembers)]

\* Taking over what p did, as far as it counted with r -------------------------
MayTouch(p) == IF p \in DeviceSigners THEN DeviceMembers ELSE Devices
DidAdmit(t, p, s) ==
  IF p \in t
  THEN (Admits(By(s, {p})) \intersect t
         \intersect (IF p \in DeviceSigners THEN DeviceMembers ELSE Nodes)) \ {p}
  ELSE {}
DidRemove(t, p, s) ==
  IF p \in t THEN (Removes(By(s, {p})) \intersect MayTouch(p)) \ {p} ELSE {}
Statement(by, admits, removes) == [by |-> by, admits |-> admits, removes |-> removes]
TakeOver(r, t, p, s) == Statement(r, DidAdmit(t, p, s), DidRemove(t, p, s) \union {p})

\* A server that hears that a device signer is retired, or that a node has left,
\* takes over from it too. That is a node some statement names, and not one that
\* only lost whoever had let it in. News about another server waits for the
\* operator, and so does nothing here unless it is this server's own statement
\* coming back to it after a snapshot was restored.
Reactions(r, t, old, new) ==
  LET v == View(r, new)
      gone == {p \in (t \ {r}) \intersect (HostSigners \union DeviceSigners) :
                 p \in Left(new) \union v.removed}
  IN {TakeOver(r, t, p, old) : p \in gone}

Init ==
  LET start == {Statement(h, HostSigners \ {h}, {}) : h \in HostSigners}
  IN /\ held = [h \in Hosts |-> start]
     /\ view = [h \in Hosts |-> View(h, start)]
     /\ saved = held
     /\ signed = {}
     /\ meant = {}
     /\ restores = 0

Take(h, x) ==
  LET new  == held[h] \union {x}
      full == new \union Reactions(h, view[h].trusted, held[h], new)
  IN /\ held' = [held EXCEPT ![h] = full]
     /\ view' = [view EXCEPT ![h] = View(h, full)]

Sign(h, x) == /\ Cardinality(signed) < MaxStatements
              /\ x \notin held[h]
              /\ Take(h, x)
              /\ signed' = signed \union {x}
              /\ UNCHANGED <<saved, restores>>

Live(h) == \A k \in Hosts : h \notin Own(k, held[k])

\* An operator or a signer's phone admits a device that is new to the mesh.
Admit(h, by, d) == /\ Live(h)
                   /\ by \in view[h].trusted
                   /\ \/ by = h
                      \/ by \in DeviceSigners /\ d \in DeviceMembers
                   /\ d \notin view[h].trusted \union view[h].removed
                   /\ d \notin meant
                   /\ Sign(h, Statement(by, {d}, {}))
                   /\ UNCHANGED meant
RemoveMember(h, by, d) == /\ Live(h)
                          /\ by \in {h} \union view[h].signers
                          /\ d \in (view[h].trusted \intersect DeviceMembers)
                          /\ Sign(h, Statement(by, {}, {d}))
                          /\ meant' = meant \union {d}
Retire(h, p) == /\ Live(h)
                /\ p \in view[h].trusted \ {h}
                /\ Sign(h, TakeOver(h, view[h].trusted, p, held[h]))
                /\ meant' = meant \union {p}
Leave(p) == /\ Live(p) /\ p \in Retirable
            /\ Sign(p, Statement(p, {}, {p}))
            /\ meant' = meant \union {p}

\* A thief signs one node in or out at a time, and any server may receive it.
Steal(h, p) ==
  \E on \in Nodes \ {p}, admits \in BOOLEAN :
    /\ Sign(h, IF admits THEN Statement(p, {on}, {}) ELSE Statement(p, {}, {on}))
    /\ meant' = IF admits THEN meant ELSE meant \union {on}

\* Any server gets any one statement from any other, in any order, or never.
Hear(h, k) == \E x \in held[k] \ held[h] :
  /\ Take(h, x)
  /\ UNCHANGED <<saved, signed, meant, restores>>

Save(h) == /\ restores < Restores /\ saved[h] # held[h]
           /\ saved' = [saved EXCEPT ![h] = held[h]]
           /\ UNCHANGED <<held, view, signed, meant, restores>>
Restore(h) == /\ restores < Restores /\ saved[h] # held[h]
              /\ held' = [held EXCEPT ![h] = saved[h]]
              /\ view' = [view EXCEPT ![h] = View(h, saved[h])]
              /\ restores' = restores + 1
              /\ UNCHANGED <<saved, signed, meant>>

Next == \/ \E h \in Hosts, by \in HostSigners \union DeviceSigners, d \in Devices :
             Admit(h, by, d) \/ RemoveMember(h, by, d)
        \/ \E h \in Hosts, p \in Retirable : Retire(h, p)
        \/ \E p \in Hosts : Leave(p)
        \/ \E h, k \in Hosts : h # k /\ Hear(h, k)
        \/ \E h \in Hosts \ Thieves, p \in Thieves : Steal(h, p)
        \/ \E h \in Hosts : Save(h) \/ Restore(h)
Spec == Init /\ [][Next]_vars

\* What has to hold --------------------------------------------------------
\* Nobody loses a server's trust unless somebody meant to remove them.
Kept == [][restores' = restores =>
           \A h \in Hosts : Live(h)' =>
             (view[h].trusted \ view[h].trusted') \subseteq meant']_vars
\* Whoever a server has seen removed never comes back there.
StaysOut == [][restores' = restores =>
           \A h \in Hosts \ Thieves : Live(h)' =>
             (view[h].removed \intersect view[h].trusted') = {}]_vars
\* A stolen server never cuts one server off from another.
ServersStay == [][restores' = restores =>
           \A h \in Hosts \ Thieves : (Live(h)' /\ Own(h, held[h]') = Own(h, held[h])) =>
             ((view[h].trusted \ view[h].trusted') \intersect Hosts) \subseteq Thieves]_vars

\* Once everyone has heard everything, servers that have removed the same
\* servers agree on everyone else.
Settled == \A h, k \in Hosts : held[h] = held[k]
Agree == Settled =>
  \A h, k \in Hosts : (/\ Live(h) /\ Live(k) /\ {h, k} \intersect Left(held[h]) = {}
                       /\ Own(h, held[h]) \intersect Hosts = Own(k, held[k]) \intersect Hosts)
     => view[h].trusted = view[k].trusted
=============================================================================
