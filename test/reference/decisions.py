"""Small categorical forecasts. Simulations only read already resolved observations."""
from collections import Counter, defaultdict, deque
from math import log2

from intentions import PRIOR

TOOLS = ("search","inspect","edit","attempt","check")
ROLES = ("request","interaction","agent")
DEPTH, WIDTH = 3, 3
MIN_SUPPORT = 5


def context(role, goal, previous, omit, feedback, check_needed):
    # These are plausible alternatives, never a list of authorized tools.
    mask = int("edit" in omit) + 2*int("check" in omit)
    return [role,goal,previous,mask,feedback,int(check_needed)]


def choices(key):
    if key[0]=="request":
        return tuple(PRIOR)
    mask = key[3]
    return tuple(a for a in TOOLS if not (mask&1 and a=="edit" or
                                         mask&2 and a in ("attempt","check")))


def distribution(counts, key):
    labels = choices(key)
    n = sum(counts.get(a,0) for a in labels)
    # One pseudo-observation spread across the available categories.
    probs = {a:(counts.get(a,0)+1/len(labels))/(n+1) for a in labels}
    return probs,n


def decide(probs,n):
    top = max(probs,key=probs.get)
    entropy = -sum(p*log2(p) for p in probs.values())/log2(len(probs))
    reason = ("sparse" if n<MIN_SUPPORT else "uncertain" if
              probs[top]<.55 or entropy>.75 else "ranked")
    return top,reason


def counts(db,project,host,name,now,decay):
    rows = db.execute("""SELECT action,weight,seen FROM patterns
        WHERE project=? AND host=? AND goal='decision' AND context=?
        AND seen BETWEEN ? AND ?""",(project,host,name,now-90*86400,now))
    return {a:w*decay(t,now) for a,w,t in rows}


def issue(db,project,host,now,key,decay):
    name = "decision:"+"/".join(map(str,key))
    probs,n = distribution(counts(db,project,host,name,now,decay),key)
    # Freeze reliability at issue time, including when other sessions interleave.
    raw = max(probs.values())
    bucket = "confidence:"+key[0]+":"+str(min(4,int(raw*5)))
    past = counts(db,project,host,bucket,now,decay)
    confidence = (8*raw+past.get("hit",0))/(8+sum(past.values()))
    return dict(at=now,key=key,probs=probs,support=n,bucket=bucket,confidence=confidence)


def resolve(db,project,host,now,pending,actual,learn):
    if not pending:
        return
    key,probs = pending["key"],pending["probs"]
    age = now-pending["at"]
    if not 0<=age<=(1800 if key[0]=="request" else 300):
        return
    if actual not in probs:
        return dict(role=key[0],outside=True)
    top,reason = decide(probs,pending["support"])
    if reason=="ranked" and pending["confidence"]<.55:
        reason="unreliable"
    # Keep high-volume event classes responsive rather than saturating the
    # store's per-label ceiling independently for hits and misses.
    name = "decision:"+"/".join(map(str,key))
    db.execute("""UPDATE patterns SET weight=weight*.97 WHERE project=? AND host=?
                  AND goal='decision' AND context IN (?,?)""",
               (project,host,name,pending["bucket"]))
    learn(db,project,host,"decision",[name],actual,now)
    learn(db,project,host,"decision",[pending["bucket"]],"hit" if top==actual else "miss",now)
    return dict(key=key,actual=actual,top=top,raw=round(probs[top],5),
                confidence=round(pending["confidence"],5),
                reason=reason,seconds=age,
                brier=round(sum((p-int(a==actual))**2 for a,p in probs.items()),6))


def metrics(cases):
    from statistics import mean
    ranked = [c for c in cases if c["reason"]=="ranked"]
    bins = defaultdict(list)
    for c in cases:
        bins[min(4,int(5*c["confidence"]))].append(c)
    def rate(group):
        return round(mean(c["top"]==c["actual"] for c in group),4) if group else None
    reliability = [dict(lower=i/5,n=len(group),accuracy=rate(group),
                        confidence=round(mean(c["confidence"] for c in group),4))
                   for i,group in sorted(bins.items())]
    def error(field):
        return round(mean((c[field]-int(c["top"]==c["actual"]))**2 for c in cases),5) if cases else None
    return dict(raw_top_brier=error("raw"),adjusted_top_brier=error("confidence"),
                observed=len(cases),ranked=len(ranked),accuracy=rate(ranked),
                coverage=round(len(ranked)/len(cases),4) if cases else None,
                abstentions=Counter(c["reason"] for c in cases if c["reason"]!="ranked"),
                brier=round(mean(c["brier"] for c in cases),5) if cases else None,
                reliability=reliability)


def successor(state, action):
    _, goal, _, mask, feedback, need = state
    return ("agent", goal, action, mask, "none" if action == "edit" else feedback,
            1 if action == "edit" and not mask & 2 else need)


def rollout(model,key):
    """Feed predicted actions back in without inventing external check results."""
    beam = [(1.0,(),tuple(key))]
    for _ in range(DEPTH):
        branches = []
        for weight,path,state in beam:
            probs,n = distribution(model.get(state,{}),state)
            if decide(probs,n)[1]!="ranked":
                continue
            for action,p in probs.items():
                if p<.1 or action=="check" and len(path)+1<DEPTH:
                    continue
                future = successor(state, action)
                branches.append((weight*p,path+(action,),future))
        beam = sorted(branches,reverse=True)[:WIDTH]
    return [path for _,path,_ in beam]


def tally(bucket, pick, actual):
    bucket["cases"] += 1
    bucket["silent" if pick is None else "correct" if pick == actual else "wrong"] += 1


def common_read(probs, support, mask, openings):
    """Only anticipate a read when both plausible requests independently favor it."""
    if support < MIN_SUPPORT or decide(probs, support)[1] != "uncertain":
        return
    first, second, third = sorted(probs, key=probs.get, reverse=True)[:3]
    if probs[second] < .2 or probs[second] == probs[third]:
        return
    picks = set()
    for goal in (first, second):
        key = ("interaction", goal, goal, mask, "none", 0)
        pick, reason = decide(*distribution(openings.get((goal, mask), {}), key))
        if reason != "ranked" or pick not in ("inspect", "search"):
            return
        picks.add(pick)
    if len(picks) == 1:
        return picks.pop()


def retry_label(event):
    """A failed check followed immediately by another failed check on the same profile."""
    pos = event["position"]
    if not pos:
        return
    prev = event["line"][pos-1]
    if (prev["action"] != "check" or prev["outcome"] != "failed"
            or prev["profile"] not in ("go", "node", "python")
            or event["at"]-prev["at"] != event["decision"]["seconds"]):
        return
    if event["action"] != "check":
        return prev["profile"], False
    if event["profile"] == prev["profile"] and event["outcome"] in ("passed", "failed"):
        return prev["profile"], event["outcome"] == "failed"
    return prev["profile"], None


def score_retry(event, retries, risk):
    label = retry_label(event)
    if not label:
        risk["unknown"] += 1
        return
    profile, repeated = label
    history = retries.get(profile, Counter())
    n = sum(history.values())
    warn = n >= MIN_SUPPORT and history[True] > n/2
    if repeated is None:
        risk["unknown"] += 1
        risk["ungraded_flags"] += warn
        return
    risk["flagged" if warn else "silent"] += 1
    risk["repeat_failures"] += repeated
    risk["false_alarms"] += warn and not repeated
    risk["missed"] += not warn and repeated


def compare_reads(results, event, key, model, probs, support, ranked):
    """Forecast before reading outcomes. Only a read may precede a second read."""
    from experiments import plan
    if support < MIN_SUPPORT or key[0] == "request":
        return
    mass = {a: probs[a] for a in ("inspect", "search")}
    for first in mass:
        state = successor(key, first)
        future, n = distribution(model.get(state, {}), state)
        second, reason = decide(future, n)
        if reason == "ranked" and second in mass and second != first:
            mass[second] += probs[first] * future[second]
    best = max(mass, key=mass.get)
    if mass["inspect"] == mass["search"]:
        best = None
    picks = {"one": plan(probs, ranked), "two": plan(mass, best)}

    case = event["decision"]
    actual = case["actual"]
    line = event.get("line", ())
    pos = event.get("position", 0) + 1
    follow = line[pos] if pos < len(line) else None
    for name, pick in picks.items():
        bucket = results[name]
        if not pick:
            bucket["idle"] += 1
            continue
        bucket["issued"] += 1
        lead = case["seconds"]
        if actual != pick and actual in mass:
            observed = follow.get("decision", {}) if follow else {}
            if (not follow or tuple(observed.get("key", ())) != successor(key, actual)
                    or follow["at"] - event["at"] != observed.get("seconds")):
                bucket["ungraded"] += 1
                continue
            lead += observed["seconds"]
            actual_next = observed["actual"]
        else:
            actual_next = actual
        if actual_next != pick or lead > 300:
            bucket["wasted"] += 1
        elif lead < 5:
            bucket["late"] += 1
        else:
            bucket["matched"] += 1
            bucket["lead_seconds"] += lead


def experiments(events, split, seen, tables):
    """Replay resolved choices only. No changes to live policy, storage or permissions."""
    if not split or split >= len(events):
        return {"status": "insufficient"}
    if any(a["at"] > b["at"] for a,b in zip(events, events[1:])):
        return {"status": "clock_reversal"}
    from experiments import Replay
    trial = Replay()
    model, simple, previous, openings, retries = tables
    cutoff = events[split-1]["at"]
    recent = defaultdict(lambda: deque(maxlen=12))
    policies = defaultdict(lambda: defaultdict(Counter))
    timing = defaultdict(Counter)
    risk, shared = Counter(), Counter()
    ranked = defaultdict(lambda: defaultdict(list))
    cursor = excluded = 0
    # A slower pending forecast may resolve after another session's answer.
    # Only advance history to strictly before the original issue time.
    pending = [(e["at"]-e["decision"]["seconds"], i)
               for i,e in enumerate(events[split:], split)
               if e["session"] not in seen and "key" in e.get("decision", {})]
    for issued, i in sorted(pending):
        if issued <= cutoff:
            excluded += 1
            continue
        while cursor < i and events[cursor]["at"] < issued:
            old = events[cursor].get("decision", {})
            if "key" in old:
                old_key = tuple(old["key"])
                recent[old_key].append(old["actual"])
                trial.resolve(cursor, old_key, old["actual"])
            cursor += 1
        e = events[i]
        c = e["decision"]
        key, actual = tuple(c["key"]), c["actual"]
        role, _, signal, mask, feedback, _ = key
        picks, forecasts, supports = {}, {}, {}
        for name, weights in (("frequency", simple.get(role, {})),
                              ("previous", previous.get((role, signal), {})),
                              ("frozen", model.get(key, {})),
                              ("exact", trial.counts.get(key, {})),
                              ("recent", Counter(recent.get(key, ())))):
            forecasts[name], supports[name] = distribution(weights, key)
        trial.forecasts(key, forecasts, supports)
        for name, probs in forecasts.items():
            # A broad prior cannot unlock a sparse exact context.
            top, reason = decide(probs, supports[name])
            if reason == "ranked":
                ranked[role][name].append((probs[top], top == actual))
            picks[name] = top if reason == "ranked" else None
        picks["recorded"] = c["top"] if c["reason"] == "ranked" else None
        # A disagreement may veto a forecast. Never override a live abstention.
        conflict = picks["recent"] and picks["recent"] != picks["recorded"]
        picks["guarded"] = None if conflict else picks["recorded"]
        if picks["recorded"]:
            ranked[role]["recorded"].append((c["confidence"], c["top"] == actual))
        trial.grade(i, role, c, forecasts, picks)
        for name, pick in picks.items():
            tally(policies[role][name], pick, actual)
        if role == "request":
            pick = common_read(*distribution(model.get(key, {}), key), mask, openings)
            if pick:
                shared["issued"] += 1
                nxt = e["line"][e["position"]+1:e["position"]+2]
                follow = nxt[0].get("decision", {}) if nxt else {}
                k = follow.get("key")
                if (k and k[0] == "interaction" and k[2] == actual and k[3] == mask
                        and nxt[0]["at"]-e["at"] == follow["seconds"]):
                    tally(shared, pick, follow["actual"])
            continue
        compare_reads(trial.lookahead, e, key, model, forecasts["frozen"], supports["frozen"],
                      picks["frozen"])
        failed = role == "agent" and signal == "check" and feedback == "failed"
        phase = "opening" if role == "interaction" else "after_failure" if failed else "other"
        tally(timing[phase], picks["recorded"], actual)
        if picks["recorded"] == actual:
            timing[phase]["lead_seconds"] += c["seconds"]
        if failed:
            score_retry(e, retries, risk)
    return dict(status="shadow" if pending and excluded < len(pending) else "insufficient",
                matched_correct=matched_hits(ranked), excluded_overlap=excluded,
                comparisons={name: matched_hits(ranked, name) for name in ("hierarchical", "adaptive", "exact", "frozen", "frequency", "previous")},
                incremental={"pooling": matched_hits(ranked, "hierarchical", "exact"),
                             "weighting": matched_hits(ranked, "adaptive", "recent")},
                brier=trial.summary(), correct_lead_seconds=trial.leads,
                preparation=trial.preparations, lookahead=trial.lookahead,
                policies=policies, timing=timing, shared_read=shared, repeat_failure=risk)


def matched_hits(ranked, challenger="recent", control="recorded"):
    matched = {}
    for role, groups in ranked.items():
        budget = min(len(groups.get(challenger, ())), len(groups.get(control, ())))
        if budget:
            # Stable sort: equal confidence never breaks ties using the outcome.
            matched[role] = dict(budget=budget)
            for name in (challenger, control):
                best = sorted(groups[name], key=lambda item: -item[0])[:budget]
                matched[role][name] = sum(hit for _,hit in best)
    return matched


def holdout(events):
    """Freeze a prefix. Only score sessions first seen after the split."""
    from statistics import mean
    split = len(events)*7//10
    train = events[:split]
    seen = {e["session"] for e in train}
    model = defaultdict(Counter)
    simple = defaultdict(Counter)
    previous = defaultdict(Counter)
    openings = defaultdict(Counter)
    retries = defaultdict(Counter)
    tables = model, simple, previous, openings, retries
    for e in train:
        c = e.get("decision",{})
        if "key" in c:
            role, _, signal, mask, feedback, _ = c["key"]
            model[tuple(c["key"])][c["actual"]] += 1
            simple[role][c["actual"]] += 1
            previous[role,signal][c["actual"]] += 1
            if role == "interaction":
                openings[signal, mask][c["actual"]] += 1
            elif role == "agent" and signal == "check" and feedback == "failed":
                label = retry_label(e)
                if label and label[1] is not None:
                    retries[label[0]][label[1]] += 1
    opportunities = Counter()
    scored = defaultdict(list)
    starts = deque(maxlen=256)
    sessions = set()
    for e in events[split:]:
        c = e.get("decision",{})
        if e["session"] in seen or "key" not in c:
            continue
        key = tuple(c["key"])
        role = key[0]
        probs,n = distribution(model.get(key,{}),key)
        prior,_ = distribution(simple[role],key)
        last,_ = distribution(previous[role,key[2]],key)
        top,reason = decide(probs,n)
        sessions.add(e["session"])
        opportunities[role]+=1
        if reason=="ranked":
            scored[role].append((top==c["actual"],max(prior,key=prior.get)==c["actual"],
                                 max(last,key=last.get)==c["actual"]))
        if role=="interaction":
            starts.append((e,key))
    results = {}
    for role in ROLES:
        pairs = scored[role]
        half = len(pairs)//2
        def accuracy(group,index=0):
            return round(mean(row[index] for row in group),4) if group else None
        results[role]=dict(opportunities=opportunities[role],graded=len(pairs),accuracy=accuracy(pairs),
                           frequency=accuracy(pairs,1),previous_signal=accuracy(pairs,2),
                           drift=round(accuracy(pairs[half:])-accuracy(pairs[:half]),4)
                           if half>=20 else None)
    complete = issued = hits = 0
    for e,key in starts:
        line = e["line"][e["position"]:e["position"]+DEPTH]
        if (len(line)!=DEPTH or line[-1]["at"]-e["at"]+e["decision"]["seconds"]>300
                or any(x.get("origin") not in ("tool","runner") for x in line)):
            continue
        complete += 1
        paths = rollout(model,key)
        issued += bool(paths)
        hits += tuple(x["action"] for x in line) in paths
    return dict(sessions=len(sessions),roles=results,
                experiments=experiments(events, split, seen, tables),
                simulation=dict(complete=complete,issued=issued,exact_hits=hits))


def report(events,replay):
    current = [e for e in events if "decision" in e]
    out = dict(automatic_promotion=False,request_author="unknown")
    for role in ROLES:
        cases = [e["decision"] for e in current if e["decision"].get("key",[None])[0]==role]
        out[role] = metrics(cases)
        out[role]["outside_choices"] = sum(e["decision"].get("role")==role for e in current)
    if replay:
        out["holdout"] = holdout([e for e in events if "decision_v" in e])
    return out
