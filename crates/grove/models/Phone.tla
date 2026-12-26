------------------------------- MODULE Phone -------------------------------
(* Which servers a phone trusts. It has no operator to ask about removing a
   server, so it follows one server and applies that one's removals. When the
   server it follows leaves or goes quiet, it follows another. News reaches it
   one statement at a time, in any order.

   It keeps a list of servers. It adds each that one on the list lets in, and
   drops one when that one leaves, or the server it follows has removed it.

   Run with TLC: java -cp tla2tools.jar tlc2.TLC -config Phone-honest.cfg Phone.tla
   Phone-careless.cfg is meant to fail: it is a phone that follows any server
   it trusts, disputed or not.

   spec: MTRU#hosts-a-device-trusts, MTRU#removing-a-host-node *)
EXTENDS Naturals, FiniteSets
CONSTANTS Hosts,        \* host signers
          Start,        \* those in the mesh when the phone joins
          First,        \* the one that let the phone in
          Thieves,      \* those whose key somebody else holds
          MaxSteps,     \* how many things the servers do
          AvoidDisputed \* whether it won't follow a server that another has removed

VARIABLES signed,   \* every statement by a server
          held,     \* those the phone holds
          follows,  \* the server it follows
          followed, \* every server it has followed
          list,     \* the servers on its list, whether or not they have left
          gone,     \* servers it has applied a removal of
          steps
vars == <<signed, held, follows, followed, list, gone, steps>>

Statement(by, admits, removes) == [by |-> by, admits |-> admits, removes |-> removes]
Left(s)    == {x.by : x \in {y \in s : y.by \in y.removes}}
Own(h, s)  == UNION {x.removes : x \in {y \in s : y.by = h}}
RECURSIVE Closure(_, _, _)
Closure(may, s, got) ==
  LET more == CHOOSE v \in
        {got \union (UNION {x.admits : x \in {y \in s : y.by \in got}} \intersect may)} : TRUE
  IN IF more = got THEN got ELSE Closure(may, s, more)

\* What a server makes of what everyone has signed, and what the phone does.
Sees(h, s) == Closure(Hosts \ (Own(h, s) \union Left(s)), s, {h})
PhoneSees(s, rs, g) ==
  LET may == Hosts \ (g \union Left(s)) IN Closure(may, s, rs \intersect may)
Trusts == PhoneSees(held, list, gone)

Init == /\ signed = {Statement(h, Start \ {h}, {}) : h \in Start}
        /\ held = signed
        /\ follows = First
        /\ list = Start
        /\ followed = {First}
        /\ gone = {}
        /\ steps = 0

Working(h) == h \notin Left(signed)
Do(new) == /\ steps < MaxSteps /\ ~(new \subseteq signed)
           /\ signed' = signed \union new
           /\ steps' = steps + 1
           /\ UNCHANGED <<held, follows, followed, list, gone>>
Joined(h) == h \in Start \/ \E x \in signed : h \in x.admits

\* A new server and the one that lets it in admit each other.
Admit(h, n) == /\ Joined(h) /\ ~Joined(n) /\ Working(h)
               /\ Do({Statement(h, {n}, {}), Statement(n, {h}, {})})
\* An operator retires a server, taking over what it did.
Retire(h, p) == /\ h \notin Thieves /\ Working(h) /\ p # h /\ p \in Sees(h, signed)
                /\ Do({Statement(h, Sees(h, signed) \ {h, p}, {p})})
\* A server leaves, and every other takes over from it.
Leave(p) == /\ Joined(p) /\ Working(p)
            /\ Do({Statement(p, {}, {p})} \union
                  {Statement(h, Sees(h, signed) \ {h, p}, {}) :
                     h \in {k \in Hosts \ {p} : Joined(k) /\ Working(k) /\ p \in Sees(k, signed)}})
Steal(p, on) == p \in Thieves /\ on # p /\ Do({Statement(p, {}, {on})})

\* The phone.
Hear == \E x \in signed \ held :
          /\ held' = held \union {x}
          /\ gone' = gone \union (Own(follows, held') \ {follows})
          /\ list' = PhoneSees(held', list \union Trusts, gone')
          /\ UNCHANGED <<signed, follows, followed, steps>>
Disputed(h) == \E k \in Trusts \ {h} : h \in Own(k, held)
\* A server may have gone quiet at any time.
Follow(h) == /\ h \in Trusts \ {follows}
             /\ AvoidDisputed => ~Disputed(h)
             /\ follows' = h
             /\ followed' = followed \union {h}
             /\ gone' = gone \union (Own(h, held) \ {h})
             /\ UNCHANGED <<signed, held, list, steps>>
Next == \/ \E h, k \in Hosts : Admit(h, k) \/ Retire(h, k) \/ Steal(h, k)
        \/ \E h \in Hosts : Leave(h) \/ Follow(h)
        \/ Hear
Spec == Init /\ [][Next]_vars

\* Once it has heard everything, a phone trusts every working server that the one
\* it follows trusts, or if that one has left, those it started with. Only a
\* removal by a server it has followed is an exception. So a replacement works at
\* once, and a stolen server cuts nobody off unless the phone has followed it.
Wanted == {h \in (IF Working(follows) THEN Closure(Hosts \ (gone \union Left(signed)), signed, {follows}) ELSE Start) :
             Working(h) /\ \A k \in followed : h \notin Own(k, signed)}
NotCutOff == held = signed => Wanted \subseteq Trusts
\* A server whose removal the phone has applied never comes back.
StaysOut == gone \intersect Trusts = {}
\* A phone never starts following a server that another one it trusts has removed.
NotFooled == [][follows' # follows =>
   ~(Working(follows') /\ \E k \in Trusts \ {follows'} : follows' \in Own(k, held))]_vars
=============================================================================
