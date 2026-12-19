-------------------------- MODULE Storage --------------------------
EXTENDS Naturals
CONSTANT Fault
VARIABLES phase, schema, ready, newest, retained
vars == <<phase, schema, ready, newest, retained>>
Init == /\ phase = "Old" /\ schema = 1 /\ ready = FALSE
        /\ newest = 0 /\ retained = 0
Begin == /\ phase = "Old" /\ phase' = "Pending"
         /\ UNCHANGED <<schema, ready, newest, retained>>
Commit == /\ phase = "Pending" /\ phase' = "Open"
          /\ schema' = 2 /\ ready' = TRUE /\ UNCHANGED <<newest, retained>>
Interrupt == /\ phase = "Pending" /\ phase' = "Stopped"
             /\ schema' = (IF Fault = "partial" THEN 2 ELSE 1)
             /\ UNCHANGED <<ready, newest, retained>>
Receive == /\ phase = "Open"
           /\ \E stamp \in 1..2 :
               /\ newest' = (IF stamp > newest THEN stamp ELSE newest)
               /\ retained' = (IF stamp > retained \/ Fault = "late" THEN stamp ELSE retained)
           /\ UNCHANGED <<phase, schema, ready>>
Idle == /\ phase \in {"Open","Stopped"} /\ UNCHANGED vars
Finish == Commit \/ Interrupt
Next == Begin \/ Finish \/ Receive \/ Idle
Safe == /\ (schema = 2) = ready /\ retained = newest
Spec == Init /\ [][Next]_vars /\ WF_vars(Begin) /\ WF_vars(Finish)
Progress == (phase = "Pending") ~> (phase # "Pending")
==================================================================
