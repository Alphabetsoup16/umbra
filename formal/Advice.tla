-------------------------- MODULE Advice --------------------------
CONSTANT Fault
VARIABLES phase, enabled, qualified, eligible, cooled
vars == <<phase, enabled, qualified, eligible, cooled>>
Init == /\ phase = "Start" /\ enabled \in BOOLEAN /\ qualified \in BOOLEAN
        /\ eligible \in BOOLEAN /\ cooled \in BOOLEAN
Learn == /\ phase = "Start" /\ phase' = "Ready" /\ qualified' \in BOOLEAN
         /\ UNCHANGED <<enabled, eligible, cooled>>
OptOut == /\ phase = "Ready" /\ enabled /\ enabled' = FALSE
          /\ UNCHANGED <<phase, qualified, eligible, cooled>>
Fallback == /\ phase = "Ready" /\ qualified /\ qualified' = FALSE
            /\ UNCHANGED <<phase, enabled, eligible, cooled>>
Show == /\ phase = "Ready" /\ (enabled \/ Fault = "disabled")
        /\ (qualified \/ Fault = "unqualified") /\ (eligible \/ Fault = "excluded")
        /\ (cooled \/ Fault = "repeat") /\ phase' = "Shown"
        /\ UNCHANGED <<enabled, qualified, eligible, cooled>>
Hold == /\ phase = "Ready" /\ phase' = "Silent"
        /\ UNCHANGED <<enabled, qualified, eligible, cooled>>
Finish == Show \/ Hold
Done == /\ phase \in {"Shown","Silent"} /\ UNCHANGED vars
Next == Learn \/ OptOut \/ Fallback \/ Finish \/ Done
Safe == phase = "Shown" => enabled /\ qualified /\ eligible /\ cooled
Spec == Init /\ [][Next]_vars /\ WF_vars(Learn) /\ WF_vars(Finish)
Progress == (phase = "Start") ~> (phase \in {"Shown","Silent"})
==================================================================
