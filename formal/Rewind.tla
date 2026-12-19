-------------------------- MODULE Rewind --------------------------
CONSTANT Fault
VARIABLES phase, apply, saved, written
vars == <<phase, apply, saved, written>>
Init == /\ phase = "Open" /\ apply \in BOOLEAN /\ saved = FALSE /\ written = FALSE
Save == /\ phase = "Open" /\ apply /\ saved' = TRUE /\ phase' = "Saved"
        /\ UNCHANGED <<apply, written>>
Restore == /\ (phase = "Saved" \/ (phase = "Open" /\ Fault = "unsaved" /\ apply)
               \/ (phase = "Open" /\ Fault = "preview" /\ ~apply))
           /\ written' = TRUE /\ phase' = "Restored" /\ UNCHANGED <<apply, saved>>
Stop == /\ phase \in {"Open","Saved"} /\ phase' = "Stopped"
        /\ UNCHANGED <<apply, saved, written>>
Finish == Stop \/ Restore
Done == /\ phase \in {"Stopped","Restored"} /\ UNCHANGED vars
Next == Save \/ Finish \/ Done
Safe == /\ (written => apply /\ saved) /\ (saved => apply)
Spec == Init /\ [][Next]_vars /\ WF_vars(Finish)
Progress == (phase = "Open") ~> (phase \in {"Stopped","Restored"})
==================================================================
