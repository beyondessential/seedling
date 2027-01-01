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

\* A statement is plain, or a copy that stands on the word of the signers in `from`.
Plain(s) == {x \in s : x.from = {}}

\* What the rules give, for a server r holding the statements s ---------------
\* They are those of layers.als.
Left(s) == {x.by : x \in {y \in Plain(s) : y.by \in y.removes}}
Own(r, s) == UNION {x.removes : x \in {y \in Plain(s) : y.by = r}}
OwnRevoked(r, s) == UNION {x.revokes : x \in {y \in Plain(s) : y.by = r}}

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
      ownv == OwnRevoked(r, s)
      st   == {x \in s : x.from \subseteq HostSigners \ ownv}
      hs   == Closure(Hosts \ (left \union own), st, {r})
      hw   == By(st, hs)
      ss   == ((Admits(hw) \intersect DeviceSigners) \ Removes(hw)) \ left
      rev  == (ownv \intersect Hosts) \union
                ((UNION {x.revokes : x \in hw}) \intersect DeviceSigners)
      aw   == {x \in By(s, hs \union ss) : x.from \intersect rev = {}}
      ms   == ((Admits(aw) \intersect DeviceMembers) \ Removes(aw)) \ left
  IN [trusted |-> hs \union ss \union ms,
      signers |-> ss,
      words   |-> hw \union aw,
      revoked |-> rev,
      removed |-> (own \intersect Hosts) \union (Removes(hw) \intersect DeviceSigners)
                    \union (Removes(aw) \intersect DeviceMembers)]

\* Taking over what p did, as far as it counted with r: one copy for each set of
\* signers that p's own statements stood on -----------------------------------
May(p) == IF p \in DeviceSigners THEN DeviceMembers ELSE Nodes
Statement(by, admits, removes) ==
  [by |-> by, admits |-> admits, removes |-> removes, revokes |-> {}, from |-> {}]
Revocation(by, nodes) == [Statement(by, {}, nodes) EXCEPT !.revokes = nodes]
Mark(f, p) == f \union {p}
Unmarked(f, p) == {}
Copies(r, v, p) ==
  LET did == {x \in v.words : x.by = p}
      Copy(f) == LET g == {x \in did : x.from = f} IN
        [by |-> r, from |-> Mark(f, p),
         admits  |-> (Admits(g) \intersect v.trusted \intersect May(p)) \ {p, r},
         removes |-> ((Removes(g) \intersect May(p)) \ Hosts) \ {p},
         revokes |-> ((UNION {x.revokes : x \in g}) \intersect May(p)) \ (Hosts \union {p})]
  IN {c \in {Copy(x.from) : x \in did} : c.admits \union c.removes # {}}

\* A server takes over from a signer that it hears has left or is retired. News
\* about another server waits for the operator, and so does nothing here unless
\* it is this server's own statement coming back after a snapshot was restored.
Reactions(r, old, new) ==
  LET v == View(r, new)
      gone == {p \in (old.trusted \ {r}) \intersect (HostSigners \union DeviceSigners) :
                 p \in (Left(new) \union v.removed) \ v.revoked}
  IN UNION {Copies(r, old, p) : p \in gone}

\* What everyone holds at the start: servers that have let each other in and, in
\* the runs that say so, devices let in by one server, or a phone by the stolen one.
Servers == {Statement(h, HostSigners \ {h}, {}) : h \in HostSigners}
Start == Servers
Honestly == CHOOSE h \in HostSigners \ Thieves : TRUE
StartWithDevices == Servers \union {Statement(Honestly, Devices, {})}
StartWithPuppet == Servers \union {Statement(Honestly, DeviceMembers, {})}
  \union {Statement(p, DeviceSigners, {}) : p \in Thieves \intersect Hosts}

Init ==
  LET start == Start
  IN /\ held = [h \in Hosts |-> start]
     /\ view = [h \in Hosts |-> View(h, start)]
     /\ saved = held
     /\ signed = {}
     /\ meant = {}
     /\ restores = 0

Take(h, x) ==
  LET new  == held[h] \union {x}
      full == new \union Reactions(h, view[h], new)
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
                /\ Sign(h, Statement(h, {}, {p}))
                /\ meant' = meant \union {p}
Leave(p) == /\ Live(p) /\ p \in Retirable
            /\ Sign(p, Statement(p, {}, {p}))
            /\ meant' = meant \union {p}

NoClaims(p) == {{}}
Claims(p) == {{}} \union {{q} : q \in (HostSigners \union DeviceSigners) \ {p}}
\* A thief signs one node in or out at a time, or that the stolen node has left,
\* and may claim to stand on any other signer's word, which the longer runs leave out.
\* Any server may receive it.
Steal(h, p) ==
  \E on \in Nodes, admits \in BOOLEAN,
     from \in Claims(p) :
    /\ on = p => ~admits /\ from = {}
    /\ Sign(h, [Statement(p, IF admits THEN {on} ELSE {}, IF admits THEN {} ELSE {on})
                  EXCEPT !.from = from])
    /\ meant' = IF admits THEN meant ELSE meant \union {on}

\* The signers that p let in, or that one of those let in, as the review shows
\* an operator. They are revoked with it unless some other word lets them in.
Nobody(s, p) == {}
LetInBy(s, p) ==
  {n \in (Admits({x \in s : x.by = p \/ p \in x.from})
            \intersect (HostSigners \union DeviceSigners)) \ {p} :
     ~\E x \in s : n \in x.admits /\ x.by # p /\ p \notin x.from}
Revoke(h, p) == /\ Live(h) /\ h \notin Thieves
                /\ p \notin view[h].revoked
                /\ Sign(h, Revocation(h, {p} \union (LetInBy(held[h], p) \ {h})))
                /\ meant' = meant \union {p} \union LetInBy(held[h], p)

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
        \/ \E h \in Hosts \ Thieves, p \in Thieves : Revoke(h, p)
        \/ \E h \in Hosts : Save(h) \/ Restore(h)
Spec == Init /\ [][Next]_vars

\* What has to hold --------------------------------------------------------
\* Nobody loses a server's trust unless somebody meant to remove them.
Kept == [][restores' = restores =>
           \A h \in Hosts : Live(h)' =>
             (view[h].trusted \ view[h].trusted') \subseteq meant']_vars
\* What stands on the word of nobody stolen, nor of anybody revoked at h.
Honest(h) == LET bad == Thieves \union view[h].revoked
             IN {x \in held[h] : x.by \notin bad /\ x.from \intersect bad = {}}
\* Whoever a server has seen removed never comes back there, other than by the
\* revocation of whoever removed them.
StaysOut == [][restores' = restores =>
           \A h \in Hosts \ Thieves : Live(h)' =>
             ((IF view[h].revoked' = view[h].revoked THEN view[h].removed
               ELSE View(h, Honest(h)').removed) \intersect view[h].removed
                 \intersect view[h].trusted') = {}]_vars
\* A stolen server never cuts one server off from another.
ServersStay == [][restores' = restores =>
           \A h \in Hosts \ Thieves : (Live(h)' /\ Own(h, held[h]') = Own(h, held[h])) =>
             ((view[h].trusted \ view[h].trusted') \intersect Hosts) \subseteq Thieves \union Left(held[h]')]_vars

\* Once a server goes by the revocation of every thief, only what stands on no
\* thief's word counts there: whoever else let in is trusted, and whoever a
\* thief alone had removed is back.
Undone == \A h \in Hosts \ Thieves :
  (Thieves # {} /\ Thieves \subseteq view[h].revoked) =>
     view[h].trusted = View(h, Honest(h)).trusted
\* The same said without the rules: a device that an honest server here let in
\* itself, and that nobody honest signed out, is trusted. Copies aren't in `signed`.
BackAgain == \A h \in Hosts \ Thieves :
  (Thieves # {} /\ Thieves \subseteq view[h].revoked) =>
     \A d \in DeviceMembers :
        (/\ \E x \in held[h] : x.by = h /\ x.from = {} /\ d \in x.admits
         /\ ~\E x \in signed : x.by \notin Thieves /\ d \in x.removes)
        => d \in view[h].trusted

\* The same as soon as the stolen server alone is revoked.
BackAgainServer == \A h \in Hosts \ Thieves :
  (Thieves \intersect Hosts) \subseteq view[h].revoked =>
     \A d \in DeviceMembers :
        ((\E x \in held[h] : x.by = h /\ x.from = {} /\ d \in x.admits)
         /\ ~\E x \in signed : x.by \notin Thieves /\ d \in x.removes) => d \in view[h].trusted

\* Once everyone has heard everything, servers that have removed the same
\* servers agree on everyone else.
Settled == \A h, k \in Hosts : held[h] = held[k]
Agree == Settled =>
  \A h, k \in Hosts : (/\ Live(h) /\ Live(k) /\ {h, k} \intersect Left(held[h]) = {}
                       /\ Own(h, held[h]) \intersect Hosts = Own(k, held[k]) \intersect Hosts
                       /\ OwnRevoked(h, held[h]) \intersect Hosts = OwnRevoked(k, held[k]) \intersect Hosts)
     => view[h].trusted = view[k].trusted
=============================================================================
