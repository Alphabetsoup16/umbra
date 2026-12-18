"""Ordered three-action forecasts. Only fully observed paths train the model."""
from collections import Counter, defaultdict

DEPTH, WIDTH, SECONDS = 3, 3, 300


def allowed(path, omit):
    return not set(path).intersection(omit) and not ("check" in omit and "attempt" in path)


def advance(db, project, host, goal, now, history, action, signal, omit, learn, decay):
    # Condition on the last signal (including pass/fail), predict actions only.
    if len(history) == DEPTH and 0 <= now-history[0][0] <= SECONDS:
        path = [item[1] for item in history[1:]] + [action]
        learn(db, project, host, goal, ["path:"+history[0][2]], "/".join(path), now)
    recent = (history + [[now, action, signal]])[-DEPTH:]
    rows = db.execute("""SELECT action,weight,seen FROM patterns
        WHERE project=? AND host=? AND goal=? AND context=? AND seen BETWEEN ? AND ?
        ORDER BY seen DESC,action LIMIT 32""",
        (project,host,goal,"path:"+signal,now-90*86400,now))
    ranked = []
    for path, weight, seen in rows:
        steps = path.split("/")
        support = weight * decay(seen,now)
        if support >= 1.5 and allowed(steps,omit):
            ranked.append((-support,steps))
    return recent, [steps for _,steps in sorted(ranked)[:WIDTH]]


def outcomes(events):
    """Attribute only within a stream, revision and uninterrupted objective."""
    origins, boundaries, totals = Counter(), Counter(), Counter()
    approaches = defaultdict(Counter)
    before_redirect = Counter()
    last = {}
    for e in events:
        origins[e["origin"]] += 1
        if e["boundary"]:
            boundaries[e["boundary"]] += 1
            previous = last.get(e["sid"])
            if previous and 0 <= e["at"]-previous["at"] <= SECONDS:
                before_redirect[previous["action"]+" → "+e["boundary"]] += 1
        last[e["sid"]] = e
        if e["action"] != "check":
            continue
        i = e["position"]
        prior = e["line"][max(0,i-8):i]
        recent = [p for p in prior if 0 <= e["at"]-p["at"] <= SECONDS]
        profile = e["profile"]
        if profile not in ("python","node","go") or e["outcome"] not in ("passed","failed"):
            totals["inconclusive"] += 1
            continue
        edit = next((p for p in reversed(recent) if p["action"]=="edit"), None)
        if edit and edit["profile"] != profile:
            totals["unmatched"] += 1
            continue
        result = e["outcome"]
        totals[result] += 1
        key = profile + " / " + " → ".join([p["action"] for p in recent[-3:]]+["check"])
        approaches[key][result] += 1
        previous = next((p for p in reversed(recent) if p["action"]=="check"),None)
        if (previous and previous["profile"]==profile and previous["outcome"]=="failed"
                and edit and edit["position"]>previous["position"]):
            totals["post_failure_edits_rechecked"] += 1
            if result=="passed":
                totals["recovered"] += 1
    return dict(origins=origins,resets=boundaries,checks=totals,
                before_redirect=dict(before_redirect.most_common(8)),
                paths=dict(sorted(approaches.items(),key=lambda pair:-sum(pair[1].values()))[:8]))


def evaluate(events, replay):
    """Compare exact ordered paths on the same observable windows, including abstentions."""
    from statistics import median
    policies = ["recorded","repeat"]
    if replay:
        policies.extend(["cold","ignore_goal"])
    counts = {key:Counter() for key in policies}
    leads = defaultdict(list)
    pooled = defaultdict(Counter)
    cases = 0
    for e in events:
        line, i = e["line"], e["position"]
        signal = e["outcome"] or e["action"]
        picks = {"recorded":e["branches"], "repeat":[[e["action"]]*DEPTH]}
        if replay:
            # Update with the path that just finished before issuing this forecast.
            if i>=DEPTH and 0<=e["at"]-line[i-DEPTH]["at"]<=SECONDS:
                prev = line[i-DEPTH]
                path = tuple(p["action"] for p in line[i-DEPTH+1:i+1])
                pooled[prev["outcome"] or prev["action"]][path] += 1
            picks["cold"] = e["cold"]
            picks["ignore_goal"] = [list(p) for p,n in pooled[signal].most_common(32)
                                    if n>=2 and allowed(p,e["omit"])][:WIDTH]
        following = line[i+1:i+1+DEPTH]
        if len(following)!=DEPTH or not 0<=following[-1]["at"]-e["at"]<=SECONDS:
            continue
        cases += 1
        actual = [p["action"] for p in following]
        for name, choices in picks.items():
            if not choices:
                continue
            counts[name]["issued"] += 1
            counts[name]["first"] += actual==choices[0]
            if actual in choices:
                leads[name].append(following[-1]["at"]-e["at"])
    scores = {}
    for name,c in counts.items():
        n = c["issued"]
        hits = len(leads[name])
        scores[name] = dict(evaluated=n, hits=hits, coverage=round(n/cases,4) if cases else None,
                            top_one=round(c["first"]/n,4) if n else None,
                            top_three=round(hits/n,4) if n else None,
                            hits_per_opportunity=round(hits/cases,4) if cases else None,
                            median_completion_seconds=median(leads[name]) if hits else None)
    return dict(opportunities=cases,policies=scores,automatic_promotion=False)
