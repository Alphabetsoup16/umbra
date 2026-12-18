"""Silent comparisons after a verified failure. No execution or source retrieval."""
from collections import Counter, defaultdict

from foresight import LEAD, PROFILES, SECONDS, STEPS

# Two bits describe which targets were available, and later which matched.
RECEIPT, PREPARED = 1, 2
POLICIES = {
    "silent": (), "receipt": (RECEIPT,), "prepared": (PREPARED,),
    "receipt_first": (RECEIPT, PREPARED), "prepared_first": (PREPARED, RECEIPT),
}


def advance(state, pending, record, now, action, profile, outcome, target):
    """Keep keyed targets only in the open stream. Searches may precede a read."""
    probe = state.get("shadow", {}).get("probe")
    if probe and 0 <= now-probe["at"] <= SECONDS and probe["steps"] < STEPS:
        if action == "search":
            pending["probe"] = dict(probe, steps=probe["steps"]+1)
        elif action == "inspect" and target:
            hits = sum(bit for bit, key in zip((RECEIPT, PREPARED), probe["keys"]) if key == target)
            record["read"] = [probe["steps"]+1, now-probe["at"], hits]
    if action == "check" and profile in PROFILES and outcome == "failed":
        window = pending.get("window", {})
        prepared = window.get("key")
        mask = (RECEIPT if target else 0) | (PREPARED if prepared else 0)
        record["options"] = mask
        if mask == 3 and target == prepared:
            record["same_file"] = True
        if prepared:
            record["bytes"] = window["size"]
        if mask:
            pending["probe"] = dict(at=now, steps=0, keys=[target, prepared])


def follow(event):
    """Stop at a new turn or recheck. A missing target is not a failed suggestion."""
    start = event["position"]+1
    first = label = None
    end = event["at"]
    result = "unknown"
    for distance, other in enumerate(event["line"][start:start+STEPS], 1):
        age = other["at"]-event["at"]
        if (not 0 <= age <= SECONDS or other["origin"] in ("request","lifecycle")
                or other.get("resumed")):
            break
        end = other["at"]
        action = other["action"]
        first = first or action
        read = other.get("experiment", {}).get("read")
        if read and read[:2] == [distance, age]:
            label = (read[2], age)
        if action == "check":
            if other["profile"] == event["profile"] and other["outcome"] in ("passed","failed"):
                result = other["outcome"]
            break
    return first or "unobserved", result, label, end


def choose(mask, order):
    return next((bit for bit in order if mask & bit), None)


def score(cases, order):
    counts = Counter()
    for _, _, _, options, label in cases:
        pick = choose(options, order)
        if not pick:
            counts["silent"] += 1
        elif label is None:
            counts["ungraded"] += 1
        elif not pick & label[0]:
            counts["wrong"] += 1
        elif label[1] < LEAD:
            counts["late"] += 1
        else:
            counts["matched"] += 1
            counts["lead_seconds"] += label[1]
    return dict(counts, cases=len(cases), net=counts["matched"]-2*counts["wrong"])


def compare(cases, first_seen):
    # Frozen rules only. Pick on the prefix, then evaluate on newer sessions.
    from research import MIN_CASES, MIN_SESSIONS
    cut = cases[(len(cases)-1)*7//10][0]
    dev = [c for c in cases if c[1] <= cut]
    final = [c for c in cases if first_seen[c[2]] > cut]
    report = dict(status="insufficient", excluded_overlap=len(cases)-len(dev)-len(final))
    for name, group in (("development", dev), ("holdout", final)):
        graded = [c for c in group if c[4] is not None]
        report[name] = dict(cases=len(group), graded=len(graded), sessions=len({c[2] for c in graded}))
    if any(report[k]["graded"] < MIN_CASES or report[k]["sessions"] < MIN_SESSIONS
           for k in ("development","holdout")):
        return report
    # Equivalent choices on observed development masks need only one evaluation.
    # The simplest representative must still face any novel masks in the holdout.
    masks = sorted({c[3] for c in dev})
    scores, representatives, redundant = {}, {}, {}
    for name, order in POLICIES.items():
        signature = tuple(choose(mask,order) for mask in masks)
        if signature in representatives:
            redundant[name] = representatives[signature]
        else:
            representatives[signature] = name
            scores[name] = score(dev, order)
    report["development"]["equivalent"] = redundant
    # Prefer silence on a tie with zero, then fewer fallbacks and fewer errors.
    winner = min(scores, key=lambda k:(-scores[k]["net"], len(POLICIES[k]), scores[k].get("wrong",0)))
    report["development"]["policies"] = scores
    final_scores = {k:score(final,POLICIES[k]) for k in dict.fromkeys(("silent","receipt",winner))}
    report["holdout"]["policies"] = final_scores
    delta = final_scores[winner]["net"]-max(0,final_scores["receipt"]["net"])
    return dict(report, status="compared", selected=winner, delta=delta,
                comparison="regressed" if delta<0 else "no_gain" if not delta else "positive_proxy")


def summary(events):
    """Aggregate within one project and host. Old rows have no candidate snapshot."""
    groups = defaultdict(list)
    starts = {}
    totals = Counter()
    paths = defaultdict(Counter)
    clock_error = False
    previous = None
    for e in events:
        clock_error |= previous is not None and e["at"] < previous
        previous = e["at"]
        if e.get("session"):
            starts.setdefault(e["session"], e["at"])
        if e["action"] != "check":
            continue
        if e["profile"] not in PROFILES or e["outcome"] not in ("passed","failed"):
            totals["inconclusive"] += 1
            continue
        if e["outcome"] != "failed":
            continue
        totals["verification_failures"] += 1
        options = e.get("experiment", {})
        if "options" not in options or not e.get("session"):
            totals["unrecorded"] += 1
            continue
        first, result, label, end = follow(e)
        paths[first][result] += 1
        mask = options["options"]
        if not mask:
            totals["no_target"] += 1
            continue
        totals["receipt_available"] += bool(mask & RECEIPT)
        totals["prepared_available"] += bool(mask & PREPARED)
        totals["same_file"] += bool(options.get("same_file"))
        totals["indexed_bytes_referenced"] += options.get("bytes",0)
        totals["ungraded" if label is None else "graded"] += 1
        groups[e["profile"]].append((e["at"],end,e["session"],mask,label))
    if clock_error:
        return dict(status="clock_reversal", sent=0, automatic_promotion=False)
    return dict(status="observed" if groups else "insufficient", counts=totals,
                next_step_recheck=dict(paths), by_profile={k:compare(v,starts) for k,v in groups.items()},
                sent=0, time_saved=None, range_usefulness=None, automatic_promotion=False)
