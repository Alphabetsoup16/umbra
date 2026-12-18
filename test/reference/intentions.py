"""Local turn-end forecasts. Inputs are categories and opaque, scoped references."""
from collections import Counter
import json

WINDOW = 1800
PEER_WINDOW = 300
PRIOR = {"debug":"verify","implement":"verify","verify":"review","review":"implement",
         "locate":"explain","compare":"review","explain":"locate","commit":"push",
         "push":"deploy","deploy":"verify"}
EXTRA = {"commit":"commit", "push":"push", "deploy":"deploy", "explain":"explain",
         "describe":"explain", "why":"explain"}


def overlap(db, scope, host, now, state):
    """Look only at recent active streams in the identical checkout and revision."""
    keys = set(state.get("targets",[]))
    profile = state.get("profile")
    if not keys and not profile:
        return []
    signals = set()
    rows = db.execute("""SELECT body FROM streams WHERE scope=? AND host<>?
        AND seen BETWEEN ? AND ? ORDER BY seen DESC,rowid DESC LIMIT 12""",
        (scope,host,now-PEER_WINDOW,now))
    for row in rows:
        peer = json.loads(row[0])
        if peer.get("closed") or peer.get("exposed") or not peer.get("assigned"):
            continue
        if keys.intersection(peer.get("targets",())):
            signals.add("shared_target")
            if peer["picks"].get("next")=="edit":
                signals.add("possible_edit")
            if peer.get("edited") and state["goal"] in ("verify","review"):
                signals.add("possible_handoff")
        if (profile and peer.get("profile")==profile and
                peer["picks"].get("next")=="check" and "check" in state["gaps"]):
            signals.add("possible_duplicate_check")
    return sorted(signals)


def gate(pick, state, peers):
    if not pick:
        return "uncertain"
    if pick in ("commit","push","deploy"):
        return "approval_required"
    if (pick=="verify" and "check" in state["omit"] or
            pick in ("implement","debug") and "edit" in state["omit"]):
        return "excluded"
    if peers:
        return "coordinate"
    if (state["observed_check"]=="inconclusive" or
            state["observed_check"]=="failed" and pick not in ("debug","explain","locate")):
        return "unresolved_check"
    return "candidate"


def issue(db, project, scope, host, now, state, decay):
    goal = state.get("request")
    if not goal:
        return None
    peers = overlap(db,scope,host,now,state)
    outcome = state["observed_check"]
    context = "follow:"+(outcome or ("edited" if state["edited"] else "open"))
    baseline = {"failed":"debug","inconclusive":"locate","passed":"review"}.get(outcome,
                "verify" if state["edited"] else PRIOR[goal])
    rows = db.execute("""SELECT action,weight,seen FROM patterns WHERE project=? AND host=?
        AND goal=? AND context=? AND seen BETWEEN ? AND ?""",
        (project,host,goal,context,now-90*86400,now))
    ranks = Counter({baseline:1.0})
    for label,weight,seen in rows:
        ranks[label] += weight*decay(seen,now)
    best, support = ranks.most_common(1)[0]
    runner = ranks.most_common(2)[1][1] if len(ranks)>1 else 0
    pick = best if support-runner>=.5 else None
    return dict(at=now,goal=goal,context=context,baseline=baseline,pick=pick,
                gate=gate(pick,state,peers),peers=peers)


def resolve(db,project,host,now,forecast,label,correction,learn):
    if not forecast or not 0<=now-forecast["at"]<=WINDOW:
        return None
    if label and not correction:
        learn(db,project,host,forecast["goal"],[forecast["context"]],label,now)
    return dict(actual=label,redirect=correction,delay=now-forecast["at"],
                **{k:forecast[k] for k in ("pick","gate","baseline","peers")})


def summary(events):
    from statistics import median
    cases = [e["follow"] for e in events if e.get("follow")]
    known = [c for c in cases if c["actual"] and not c["redirect"]]
    graded = [c for c in known if c["pick"]]
    hits = [c for c in graded if c["pick"]==c["actual"]]
    baseline = sum(c["baseline"]==c["actual"] for c in graded)
    return dict(followups=len(cases),recognized=len(known),graded=len(graded),hits=len(hits),
                redirects=sum(c["redirect"] for c in cases),
                coverage=round(len(graded)/len(known),4) if known else None,
                accuracy=round(len(hits)/len(graded),4) if graded else None,
                baseline_hits=baseline,personalized=sum(c["pick"]!=c["baseline"] for c in graded),
                median_lead_seconds=median(c["delay"] for c in hits) if hits else None,
                gates=Counter(c["gate"] for c in cases),
                peer_signals=Counter(p for c in cases for p in c["peers"]),
                usefulness="unmeasured",automatic_promotion=False)
