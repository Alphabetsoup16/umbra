--------------------------- MODULE Writer ---------------------------
EXTENDS Naturals
CONSTANT Fault
VARIABLES phase, generation, owner, dirty, accepted, caller
vars == <<phase, generation, owner, dirty, accepted, caller>>
Init == /\ phase = "Free" /\ generation = 0 /\ owner = 0
        /\ dirty = FALSE /\ accepted = 0 /\ caller = 0

Claim == /\ generation < 2 /\ phase = "Free" /\ ~dirty
         /\ owner' \in {1, 2} /\ generation' = generation + 1
         /\ phase' = "Held" /\ accepted' = 0 /\ caller' = 0 /\ UNCHANGED dirty
Edit == /\ phase # "Free" /\ dirty' = ~dirty
        /\ UNCHANGED <<phase, generation, owner, accepted, caller>>
Expire == /\ phase = "Held" /\ phase' = "Expired"
          /\ UNCHANGED <<generation, owner, dirty, accepted, caller>>
Clear == /\ (~dirty \/ Fault = "dirty") /\ phase' = "Free" /\ owner' = 0 /\ accepted' = 0 /\ caller' = 0
         /\ UNCHANGED <<generation, dirty>>
Release == /\ phase = "Held" /\ Clear
Recover == /\ phase = "Expired" /\ Clear
Guard == /\ phase = "Held" /\ dirty
         /\ caller' \in {1, 2}
         /\ (Fault = "foreign" \/ caller' = owner)
         /\ \E ticket \in 1..generation :
              /\ Fault = "stale" \/ ticket = generation
              /\ accepted' = ticket
         /\ UNCHANGED <<phase, generation, owner, dirty>>
Done == /\ phase = "Free" /\ generation = 2 /\ UNCHANGED vars
Next == Claim \/ Edit \/ Expire \/ Release \/ Recover \/ Guard \/ Done
Safe == /\ (owner = 0) = (phase = "Free")
        /\ (accepted = 0 \/ (accepted = generation /\ caller = owner))
        /\ (dirty => phase # "Free")
Spec == Init /\ [][Next]_vars /\ WF_vars(Recover)
Progress == (phase = "Expired" /\ ~dirty) ~> (phase # "Expired" \/ dirty)
=====================================================================
