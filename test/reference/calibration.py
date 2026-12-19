"""Chronological, project-local evaluation. No hook output, training or promotion."""
from collections import Counter, defaultdict
import json
import math
import re
import sqlite3
import statistics

import predict
import trajectories
import intentions
import foresight
import decisions
from predict_store import AGENTS, SCHEMA

# Prespecified criteria for *review*, never for enabling interventions.
TARGET = {"immediate": .75, "next": .75, "workflow": .75, "session": .75,
          "file": .65, "profile": .85}
MIN_EVENTS, MIN_CASES, MIN_SESSIONS = 1000, 200, 20
HORIZONS = {**predict.HORIZONS, "file": (8,300), "profile": (8,300)}
PREFERENCES = {
    "local_only": r"\blocal only\b|\bkeep (?:it|this) local\b",
    "read_only": r"\bread[ -]only\b|\b(?:no edits|do not edit)\b",
    "ask_before_changes": r"\bask (?:me )?before (?:applying|editing|changing)\b",
    "verify_late": r"\b(?:tests?|testing|verification) (?:until |for |at )the end\b",
    "minimal_dependencies": r"\b(?:no new|avoid (?:new|additional)) dependencies\b",
}


def preferences(prompt, correction):
    """Recognize narrow, positive clauses only. Never persist the sentence."""
    labels = set()
    for clause in re.split(r"[.!?;\n]", prompt.lower()):
        if re.search(r"[`\"]|\b(?:not|never|ignore|don't|instead of|if|unless)\b", clause.replace("do not edit","no edits")):
            continue
        for name, pattern in PREFERENCES.items():
            if re.search(pattern, clause):
                labels.add(name)
    return [["correction" if correction else "instruction",name] for name in sorted(labels)]


def linked_signals(text):
    """Only whole constraints in a short request. Authorship remains unknown."""
    if len(text)>240 or re.search(
            r"""["'`“”‘’<>\[\]{}…\r\n]|\.\.\.|\b(?:agent|assistant|system|developer|"""
            r"""instructions?|says?|said|told|quoted?|example|never|ignore|instead of|if|unless)\b""",
            text, re.I):
        return []
    prefix = re.match(r"^(?:correction|actually|instead|no)[:, ]+",text,re.I)
    body = text[prefix.end():] if prefix else text
    if ":" in body or re.search(r"\bnot\b",body.lower().replace("do not edit","no edits")):
        return []
    clauses = re.split(r"[,.;!]",body.lower())
    labels = {name for clause in clauses for name,pattern in PREFERENCES.items()
              if re.fullmatch(r"(?:please |i prefer )?(?:"+pattern+r")",clause.strip())}
    return [["correction" if prefix else "instruction",name] for name in sorted(labels)]


def frames(rows, collection=None):
    # Break timelines on manual exposure, missing attribution or reset. Never
    # bridge an old recording format to a newer one using invented context.
    for row in rows:
        data = json.loads(row["scores"]).get("v3")
        # Pre-attribution rows may have neither host nor exposure fields.
        host = row["host"] if "host" in row.keys() else None
        reason = ("legacy" if not data or not host or "exposed" not in row.keys() else
                  "exposed" if row["exposed"] else
                  "unassigned" if not data.get("assigned") else "eligible")
        if collection is not None:
            counts = collection[host or "unknown"]
            counts["retained"] += 1
            counts[reason] += 1
            if reason == "eligible":
                if (data.get("decision") or {}).get("key", [])[:1]==["interaction"]:
                    counts["paired"] += 1
                if data.get("turn_start"):
                    counts["turn_starts"] += 1
                if data.get("boundary")=="task":
                    counts["task_resets"] += 1
                if data.get("linked"):
                    counts["linked"] += 1
                origin = data.get("origin")
                counts[origin if origin in ("request", "runner", "tool", "lifecycle") else "unknown"] += 1
        if reason == "eligible":
            yield dict(data, host=row["host"], action=row["action"],
                       at=row["seen"], outcome=row["outcome"], goal=row["goal"])


def replay(events):
    """Run the current policy cold, in ingestion order. No future labels or live weights."""
    db = sqlite3.connect(":memory:")
    db.row_factory = sqlite3.Row
    try:
        db.executescript(SCHEMA)
        for e in events:
            sid = e["sid"]
            if e["reset"]:
                db.execute("DELETE FROM streams WHERE actor=?",(sid,))
            refs = [[key,""] for key in e["refs"]]
            current = (e["edits"][0],"") if e["tracked"] else None
            e["cold"] = []
            e["candidate"] = predict.step(
                db,b"replay",b"fixture",sid,e["host"],e["at"],e["action"],e["intent"],
                e["needs"],refs,e["edits"],e["outcome"],e["profile"],current,e["omit"],
                e["preferences"],replay=True,capture=e["cold"]) or {}
    finally:
        db.close()


def prepare(events):
    """Attach only information available when each forecast was issued."""
    freq = defaultdict(Counter)
    last = {}
    timelines = {}
    for e in events:
        sid = e["sid"]
        if e["reset"] or sid not in timelines:
            timelines[sid] = []
            last[sid] = {}
        line = timelines[sid]
        e["position"] = len(line)
        e["line"] = line
        line.append(e)
        common = freq[e["host"]]
        common[e["action"]] += 1
        if e["edits"]:
            last[sid]["file"] = e["edits"][:3]
        if e["action"]=="check" and e["profile"] in ("node","go","python"):
            last[sid]["profile"] = e["profile"]
        e["baseline"] = dict(last[sid], repeat=e["action"], common=common.most_common(1)[0][0])


def opportunity(e, name):
    """Use identical follow-up windows for hits, misses and abstentions."""
    steps, seconds = HORIZONS[name]
    i = e["position"]+1
    following = e["line"][i:i+steps]
    if name in ("file","profile"):
        for other in following:
            age = other["at"]-e["at"]
            if not 0 <= age <= seconds:
                break
            if name=="file" and other["edits"]:
                return [(other["edits"], age)]
            if name=="profile" and other["action"]=="check" and other["profile"] in ("node","go","python"):
                return [([other["profile"]], age)]
        return
    # A partly observed horizon is censored even if a candidate happened to hit.
    if len(following)==steps and 0 <= following[-1]["at"]-e["at"] <= seconds:
        return [([other["action"]],other["at"]-e["at"]) for other in following]


def score(events, name, policy):
    cases = 0
    leads = []
    sessions = defaultdict(list)
    hits = Counter()
    issued = 0
    for e in events:
        pick=e[policy].get(name)
        issued += bool(pick)
        window=opportunity(e,name)
        if not window:
            continue
        cases+=1
        if not pick:
            continue
        base=e["baseline"]
        if name=="file":
            choices={"last":base.get(name,[]),"structural":e["refs"]}
        elif name=="profile":
            choices={"last":base.get(name,[])}
        else:
            choices={k:base[k] for k in ("repeat","common")}
        choices["model"]=pick
        result={}
        for label,choice in choices.items():
            selected=set(choice if isinstance(choice,list) else [choice])
            lead=next((age for targets,age in window if selected.intersection(targets)),None)
            result[label]=int(lead is not None)
            hits[label]+=result[label]
            if lead is not None and label=="model":
                leads.append(lead)
        sessions[e.get("session",e["sid"])].append(result)
    n=sum(map(len,sessions.values()))
    rate=hits.pop("model",0)/n if n else None
    baseline={k:v/n for k,v in hits.items()}
    # Cluster by session so one busy session cannot supply thousands of
    # independent votes. Report a conservative diagnostic, not a guarantee.
    lower={}
    if len(sessions)>=2:
        for label in ["accuracy",*baseline]:
            values=[statistics.mean(r["model"]-(r[label] if label!="accuracy" else 0) for r in group)
                    for group in sessions.values()]
            lower[label]=statistics.mean(values)-2*statistics.stdev(values)/math.sqrt(len(values))
    coverage=n/cases if cases else 0
    reasons=[]
    if len(events)<MIN_EVENTS: reasons.append("events")
    if n<MIN_CASES: reasons.append("scored")
    if len(sessions)<MIN_SESSIONS: reasons.append("sessions")
    if coverage<.2: reasons.append("coverage")
    if rate is None or rate<TARGET[name] or lower.get("accuracy",0)<TARGET[name]:
        reasons.append("accuracy")
    if not baseline or any(rate<=r or lower.get(k,0)<=0 for k,r in baseline.items()):
        reasons.append("baseline")
    if not leads or statistics.median(leads)<=0: reasons.append("lead_time")
    return dict(issued=issued,opportunities=cases,evaluated=n,hits=len(leads),sessions=len(sessions),
                coverage=round(coverage,4),accuracy=round(rate,4) if n else None,
                median_lead_seconds=statistics.median(leads) if leads else None,
                baseline={k:round(v,4) for k,v in baseline.items()},
                lift=round(rate-max(baseline.values()),4) if baseline else None,
                session_lower_estimates={k:round(v,4) for k,v in lower.items()},minimum_accuracy=TARGET[name],
                state="collecting" if reasons else "review_candidate",missing=reasons)


def separate(events):
    explicit=Counter()
    corrections=Counter()
    linked_instructions, linked_corrections = Counter(), Counter()
    support=defaultdict(set)
    habits=Counter()
    for e in events:
        for kind,tag in e["preferences"]:
            if e.get("linked"):
                (linked_corrections if kind=="correction" else linked_instructions)[tag]+=1
                continue
            (corrections if kind=="correction" else explicit)[tag]+=1
            support[tag].add(e.get("session",e["sid"]))
        if e["position"]:
            prev=e["line"][e["position"]-1]
            habits[prev["action"]+" -> "+e["action"]]+=1
    return dict(instruction_signals=explicit,correction_signals=corrections,
                linked_instruction_signals=linked_instructions,linked_correction_signals=linked_corrections,
                request_author="unknown",
                inferred_candidates={k:len(v) for k,v in support.items() if len(v)>=3},
                observed_sequences=dict(habits.most_common(8)),authority="descriptive only")


def analyze(rows,option):
    collection = defaultdict(Counter)
    events=list(frames(rows, collection))
    prepare(events)
    if option=="preferences":
        return separate(events)
    if option=="replay":
        replay(events)
    result=dict(eligible_events=len(events),excluded_events=len(rows)-len(events),
                transitions=sum(e["transition"] for e in events),policy="0.9", collection=collection, retained_events=len(rows),
                window_days=7,automatic_promotion=False,by_host={})
    for host, counts in collection.items():
        counts["excluded"] = counts["retained"] - counts["eligible"]
        counts["coverage"] = ("excluded_only" if not counts["eligible"] else
                              "runner_only" if counts["runner"] == counts["eligible"] else
                              "linked_only" if counts["linked"] and not counts["request"] else
                              "no_request" if not counts["request"] else
                              "no_operation" if not (counts["runner"] or counts["tool"]) else "observed")
    result["unobserved_hosts"] = sorted(set(AGENTS) - collection.keys())
    for host in sorted({e["host"] for e in events}):
        subset=[e for e in events if e["host"]==host]
        report=dict(events=len(subset),capabilities={name:score(subset,name,"forecast") for name in HORIZONS})
        if option=="replay":
            from recovery import summary
            report["recovery"]=summary(subset)
            report["cold_replay"]={name:score(subset,name,"candidate") for name in HORIZONS}
        # Legacy events have no ordered predictions or source labels. Rebuild
        # independent timelines so older records cannot be graded as 0.4.
        current=subset
        if any("branches" not in e for e in subset):
            current=[dict(e) for e in subset if "branches" in e]
            prepare(current)
        report["decisions"]=decisions.report(subset,option=="replay")
        report["shadow_value"]=foresight.summary(subset)
        report["next_intent"]=intentions.summary(subset)
        report["trajectory_events"]=len(current)
        report["outcomes"]=trajectories.outcomes(current)
        report["trajectories"]=trajectories.evaluate(current,option=="replay")
        result["by_host"][host]=report
    if option=="readiness":
        result.update(minimum_events=MIN_EVENTS,minimum_scored=MIN_CASES,minimum_sessions=MIN_SESSIONS,
                      human_interventions="unmeasured",agent_usefulness="unmeasured")
    return result
