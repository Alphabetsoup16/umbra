--------------------------- MODULE Checks ---------------------------
EXTENDS Naturals
CONSTANT Fault
VARIABLES phase, job, approved, current, joined, published, active
vars == <<phase, job, approved, current, joined, published, active>>
Init == /\ active = 0
        /\ phase = "Idle" /\ job = 0 /\ approved = TRUE
        /\ current = TRUE /\ joined = 0 /\ published = 0

Start == /\ (phase # "Running" \/ Fault = "duplicate") /\ job < 2
         /\ active' = active + 1
         /\ approved /\ current /\ job' = job + 1 /\ phase' = "Running"
         /\ joined' = 0 /\ published' = 0 /\ UNCHANGED <<approved, current>>
Join == /\ phase = "Running" /\ joined < 2 /\ approved /\ current
        /\ joined' = joined + 1
        /\ UNCHANGED <<phase, job, approved, current, published, active>>
Revoke == /\ phase = "Running" /\ approved /\ approved' = FALSE
          /\ UNCHANGED <<phase, job, current, joined, published, active>>
Change == /\ phase = "Running" /\ current /\ current' = FALSE
          /\ UNCHANGED <<phase, job, approved, joined, published, active>>
Abandon == /\ active' = active - 1 /\ phase = "Running" /\ phase' = "Abandoned"
           /\ UNCHANGED <<job, approved, current, joined, published>>
Publish == /\ active' = active - 1 /\ phase = "Running"
           /\ (current \/ Fault = "changed") /\ (approved \/ Fault = "revoked")
           /\ \E worker \in 1..job :
                /\ Fault = "stale" \/ worker = job
                /\ published' = worker
           /\ phase' = "Passed" /\ UNCHANGED <<job, approved, current, joined>>
Finish == Publish \/ Abandon
Done == /\ phase # "Running" /\ (job = 2 \/ ~approved \/ ~current)
        /\ UNCHANGED vars
Next == Start \/ Join \/ Revoke \/ Change \/ Publish \/ Abandon \/ Done
Safe == /\ active = (IF phase = "Running" THEN 1 ELSE 0)
        /\ (phase = "Passed" => approved /\ current /\ published = job)
        /\ (phase # "Passed" => published = 0)
        /\ joined <= 2
Spec == Init /\ [][Next]_vars /\ WF_vars(Finish)
Progress == (phase = "Running") ~> (phase # "Running")
=====================================================================
