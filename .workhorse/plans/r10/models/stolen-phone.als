/* What the holder of a removed phone's key can do with one more entry.
   Q removed phone S, and later the stolen phone P. */
open trust

one sig Q, S, P extends Node {}
one sig QS, QP, Theft extends Entry {}

fact {
  no (Q + S + P).host & True
  Q.signer = True and P.signer = True
  QS.by = Q and QS.of = S and QP.by = Q and QP.of = P
  no (QS + QP).lists and no (QS + QP).keeps
  Theft.by = P
  all n: Q + S + P | some a: Approval | a.by = Me and a.of = n
}

// S is trusted again: a fault.
broughtBack: run { some i: Interp | consistent[i] and S in trusted[i] }
  for 5 but exactly 3 Entry, exactly 1 Interp, 5 Approval, 1 Int expect 1

// A new phone that only P approved is trusted: does not happen.
newPhone: run { some i: Interp, z: Node - Me - Q - S - P |
    consistent[i] and z in trusted[i] and no a: Approval | a.of = z and a.by != P }
  for 5 but exactly 3 Entry, exactly 1 Interp, 5 Approval, 1 Int expect 0
