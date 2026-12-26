/* The Mesh trust spec's rules for which distrust entries apply and who is
   trusted, as one host judges them from the statements it holds. It covers the
   spec as of bb65648ef, and shows that the rules don't always have one answer.

   An `Interp` is a guess at which entries apply. A guess is consistent when the
   rules, given that guess, give it back.

   Left out: replacing trust roots, departures, dormancy, the year limit, and
   entries that some hosts have confirmed and others haven't. Every entry against
   a host counts as confirmed.

   Run with Alloy 6: java -jar alloy.jar exec -f -c '*' trust.als
   A `run` that finds an instance has found a fault. */
abstract sig Bool {}
one sig True, False extends Bool {}

sig Node { host: one Bool, signer: one Bool }
one sig Me extends Node {}            // the host doing the judging
fact { Me.host = True and Me.signer = True }

sig Approval { by, of: one Node } { by != of }
fact { all disj a, b: Approval | a.by != b.by or a.of != b.of }

sig Entry {
  by, of: one Node,
  lists: set Entry,                   // entries by others that stay in force
  keeps: set Approval                 // approvals by `of` that go on counting
} {
  by != of
  keeps.@by in of
}
fact { no e: Entry | e in e.^lists }  // a list is of hashes, so no cycles
fact { all e: Entry | no e.of & Me }  // nobody has removed this host

// what node types allow (MESH)
pred mayAdmit[s, n: Node] {
  s.signer = True
  s.host = True or (n.host = False and n.signer = False)
}
pred mayDistrust[s, n: Node] {
  s.signer = True
  s.host = True or n.host = False
}

fun roots: set Node { Me }
fun edges: Node -> Node {
  { s, n: Node | mayAdmit[s, n] and some a: Approval | a.by = s and a.of = n }
}
// trusted if there were no distrust entries
fun without: set Node { roots.*edges }

sig Interp { applied: set Entry }

pred counts[i: Interp, a: Approval] {
  mayAdmit[a.by, a.of]
  all e: i.applied | e.of = a.by implies a in e.keeps
}
fun stepsOf[i: Interp]: Node -> Node {
  { s, n: Node | some a: Approval | a.by = s and a.of = n and counts[i, a] }
}
fun trusted[i: Interp]: set Node {
  roots.*(stepsOf[i]) - i.applied.of
}

pred shouldApply[i: Interp, e: Entry] {
  mayDistrust[e.by, e.of] and e.by in without
  let against = { x: i.applied | x.of = e.by } | {
    some against implies
      ((some x: against | e in x.lists) or (all x: against | e.of = x.by))
    (no against and e.by not in trusted[i]) implies
      (some x: i.applied - e | e in x.lists)
  }
}
pred consistent[i: Interp] {
  all e: Entry | e in i.applied iff shouldApply[i, e]
}
// Exactly 2^n interpretations, all different, is every subset of n entries.
pred everyGuess { all disj i, j: Interp | i.applied != j.applied }

pred noAnswer { everyGuess and no i: Interp | consistent[i] }
pred twoAnswers { some disj i, j: Interp |
  i.applied != j.applied and consistent[i] and consistent[j] }


// Z was let in by P alone, and distrusts P.
oneEntry: run noAnswer
  for exactly 3 Node, exactly 1 Entry, exactly 2 Interp, 4 Approval, 1 Int expect 1

// Three phones that each distrust the next.
pred phonesOnly { all e: Entry | e.by.host = False and e.of.host = False }
ringOfThree: run { noAnswer and phonesOnly }
  for exactly 4 Node, exactly 3 Entry, exactly 8 Interp, 3 Approval, 1 Int expect 1

// Four phones that each distrust the next: nodes can disagree.
ringOfFour: run { twoAnswers and phonesOnly and no lists }
  for exactly 5 Node, exactly 4 Entry, exactly 2 Interp, 4 Approval, 1 Int expect 1
