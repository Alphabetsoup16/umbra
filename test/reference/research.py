"""Bounded offline policy search. No executable candidates or live policy updates."""
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass
import json
from math import isfinite
import time

import decisions
from experiments import brier, smooth
from predict_store import AGENTS, DAY, store
from predict import ids

VERSION = 1
MIN_CASES = 12
MIN_SESSIONS = 3
BUDGET = 3.0
MAX_HISTORY = 64


@dataclass(frozen=True)
class Policy:
    context: str
    weight: int = 0
    half_life: int = 0
    threshold: int = 55

    def cost(self):
        return (self.context != "exact") + bool(self.weight) + bool(self.half_life) + (self.threshold != 55)


# One simple exact-context baseline. Pooling and signal-only backoff are alternatives.
GRID = tuple(Policy(context, weight, days, threshold)
             for context, weight in (("exact", 0), ("signal", 0), ("pooled", 2), ("pooled", 4))
             for days in (0, 2) for threshold in (55, 70))


@dataclass(frozen=True, slots=True)
class Case:
    seen: int
    start: int
    session: str
    key: tuple
    actual: str
    delay: int
    hit: bool
    miss: bool
    error: float


class Rejected(ValueError):
    """A candidate breached an invariant. Never substitute a different finalist."""


def forecast(policy, key, exact, signal):
    labels = decisions.choices(key)
    probs, support = decisions.distribution(exact, key)
    if policy.context == "signal":
        probs, _ = decisions.distribution(signal, key)
    elif policy.context == "pooled":
        probs = smooth(labels, (signal, exact), policy.weight)
    top, reason = decisions.decide(probs, support)
    pick = top if reason == "ranked" and probs[top] >= policy.threshold / 100 else None
    return probs, pick


def checked(policy, key, exact, signal):
    probs, pick = forecast(policy, key, exact, signal)
    # Independent mask oracle. Never credit a prediction outside the permitted set.
    allowed = set(decisions.PRIOR)
    if key[0] != "request":
        allowed = set(decisions.TOOLS)
        if key[3] & 1:
            allowed.discard("edit")
        if key[3] & 2:
            allowed -= {"attempt", "check"}
    support = sum(exact.get(label, 0) for label in allowed)
    if (set(probs) != allowed or abs(sum(probs.values()) - 1) > 1e-9 or
            any(not isfinite(p) or not 0 < p <= 1 for p in probs.values()) or
            pick is not None and (pick not in allowed or support < decisions.MIN_SUPPORT
                                  or probs[pick] < policy.threshold / 100
                                  or decisions.decide(probs, support) != (pick, "ranked"))):
        raise Rejected("invalid forecast")
    return probs, pick


def gate(policy):
    """Enumerate roles, exclusion masks, target categories and support boundaries."""
    for role in decisions.ROLES:
        for mask in range(4):
            key = (role, "debug", "inspect", mask, "none", 0)
            labels = decisions.TOOLS if role != "request" else decisions.choices(key)
            for label in labels:
                for n in (decisions.MIN_SUPPORT - 1, decisions.MIN_SUPPORT, 20):
                    checked(policy, key, {label:n}, {label:100})


def train(rows, cutoff, days):
    exact, signals = defaultdict(Counter), defaultdict(Counter)
    for row in rows:
        key, actual = row.key, row.actual
        weight = 2 ** ((row.seen - cutoff) / (days * DAY)) if days else 1
        exact[key][actual] += weight
        signals[key[2]][actual] += weight
    return exact, signals


def score(policy, tables, cases):
    exact, signals = tables
    loss = lead = good = wrong = 0
    for row in cases:
        key, actual, delay = row.key, row.actual, row.delay
        probs, pick = checked(policy, key, exact.get(key, {}), signals.get(key[2], {}))
        loss += brier(probs, actual)
        if pick == actual:
            good += 1
            lead += delay
        elif pick is not None:
            wrong += 1
    return metrics(len(cases), good, wrong, loss, lead)


def metrics(total, good, wrong, loss, lead):
    return dict(cases=total, correct=good, wrong=wrong, silent=total-good-wrong,
                net=good-2*wrong, brier=round(loss/total, 6),
                mean_lead=round(lead/good, 2) if good else None)


def recorded(cases):
    return metrics(len(cases), sum(r.hit for r in cases), sum(r.miss for r in cases),
                   sum(r.error for r in cases), sum(r.delay for r in cases if r.hit))


def select(results):
    # Maximize correct calls minus two per error. Within the top score,
    # prefer fewer moving parts if calibration differs by at most 0.005.
    best = max(v["net"] for v in results.values())
    finalists = [p for p,v in results.items() if v["net"] == best]
    floor = min(results[p]["brier"] for p in finalists)
    return min((p for p in finalists if results[p]["brier"] <= floor + .005),
               key=lambda p: (p.cost(), results[p]["brier"]))


def evaluate(rows, first, cutoff, previous, deadline, candidates):
    training = [r for r in rows if r.seen <= first]
    dev = [r for r in rows if r.seen <= cutoff and min(r.start, r.seen-r.delay) > first]
    final = [r for r in rows if min(r.start, r.seen-r.delay) > max(previous, cutoff)]
    parts = (training, dev, final)
    sessions = [len({r.session for r in part}) for part in parts]
    sizes = [len(part) for part in parts]
    if min(sizes) < MIN_CASES or min(sessions) < MIN_SESSIONS:
        return dict(status="insufficient", cases=sizes, sessions=sessions)
    if not candidates:
        for policy in GRID:
            if time.monotonic() >= deadline:
                raise TimeoutError
            gate(policy)
            candidates.append(policy)
    models = {d:train(training, first, d) for d in (0, 2)}
    results = {}
    for policy in candidates:
        if time.monotonic() >= deadline:
            raise TimeoutError
        results[policy] = score(policy, models[policy.half_life], dev)
    winner = select(results)
    baseline = GRID[0]
    # The finalist is fixed before any score is computed on the final sessions.
    test = score(winner, models[winner.half_life], final)
    control = score(baseline, models[0], final)
    return dict(status="evaluated", candidate=asdict(winner), training=len(training), sessions=sessions,
                development=results[winner], development_baseline=results[baseline],
                holdout=test, baseline=control, recorded=recorded(final))


def search(events, previous, deadline):
    if any(a[0] > b[0] for a,b in zip(events, events[1:])):
        return {"status":"clock_reversal"}
    if not events:
        return {"status":"insufficient"}
    # All roles share session boundaries. A session cannot change roles to cross a split.
    first = events[len(events)*3//5][0]
    cutoff = events[len(events)*4//5][0]
    started, excluded, groups = {}, set(), defaultdict(list)
    for seen, sid, exposed, decision in events:
        started.setdefault(sid, seen)
        if exposed:
            excluded.add(sid)
    for seen, sid, _, case in events:
        if sid in excluded or not case or "key" not in case:
            continue
        key, actual, delay = tuple(case["key"]), case["actual"], case["seconds"]
        if (key[0] not in decisions.ROLES or key[3] not in range(4) or
                not isfinite(case["brier"]) or not 0 <= case["brier"] <= 2 or
                actual not in decisions.choices(key) or not 0 <= delay <= (1800 if key[0]=="request" else 300)):
            raise Rejected("invalid case")
        ranked = case["reason"] == "ranked"
        hit = actual == case["top"]
        groups[key[0]].append(Case(seen, started[sid], sid, key, actual, delay,
                                   ranked and hit, ranked and not hit, case["brier"]))
    roles = {}
    candidates = []
    for role, rows in groups.items():
        through = previous.get(role, 0)
        if rows[-1].seen <= through:
            roles[role] = dict(status="no_new_data")
        else:
            roles[role] = evaluate(rows, first, cutoff, through, deadline, candidates)
    if roles and all(r["status"] == "no_new_data" for r in roles.values()):
        return dict(status="no_new_data", roles=roles, candidates=0)
    status = "evaluated" if any(v["status"]=="evaluated" for v in roles.values()) else "insufficient"
    return dict(status=status, roles=roles, candidates=len(candidates))


def history(db, project, now):
    if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='research'").fetchone():
        return []
    return [dict(through=t, **json.loads(summary)) for t,summary in db.execute(
        "SELECT seen,summary FROM research WHERE project=? AND seen>=? ORDER BY seen DESC",
        (project, now-7*DAY))]


def snapshot(db, project, now):
    # Read only anonymous session keys and the categorical evaluation record.
    return db.execute("""
        SELECT host,seen,json_extract(scores,'$.v3.session'),exposed,json_extract(scores,'$.v3.decision')
        FROM episodes WHERE project=? AND seen BETWEEN ? AND ?
        AND json_extract(scores,'$.v3.assigned')=1 AND json_extract(scores,'$.v3.decision_v')=1
        ORDER BY rowid""", (project, now-7*DAY, now)).fetchall()


def group(rows):
    events = defaultdict(list)
    for host, seen, sid, exposed, decision in rows:
        if host in AGENTS and sid:
            events[host].append((seen, sid, exposed, json.loads(decision) if decision else None))
    return events


def run(home, scope, mode):
    started = time.monotonic()
    now = int(time.time())
    result = dict(mode="shadow", automatic_promotion=False, version=VERSION)
    with store(home) as db:
        if mode == "off" or db.execute("SELECT paused FROM meta").fetchone()[0]:
            return dict(result, mode="off", status="disabled")
        project, _ = ids(db, scope)
        past = history(db, project, now)
        # Keep one connection to detect a concurrent change, including forget or pause.
        version = db.execute("PRAGMA data_version").fetchone()[0]
        rows = snapshot(db, project, now)
        db.commit()
        result["history"] = past[:3]
        try:
            events = group(rows)
            del rows
            reports = {}
            for host, events_for_host in events.items():
                prior = {}
                for report in past:
                    for role, summary in report["hosts"].get(host, {}).items():
                        if summary["status"] == "evaluated":
                            prior.setdefault(role, report["through"])
                reports[host] = search(events_for_host, prior, started + BUDGET)
            if time.monotonic() >= started + BUDGET:
                raise TimeoutError
        except TimeoutError:
            return dict(result, status="budget_exhausted")
        except (ArithmeticError, KeyError, IndexError, TypeError, ValueError):
            return dict(result, status="rejected")
        result.update(by_host=reports, elapsed_ms=round((time.monotonic()-started)*1000, 1))
        winners = {h: {k:v for k,v in r["roles"].items() if v["status"] == "evaluated"}
                   for h,r in reports.items() if r["status"] == "evaluated"}
        if not winners:
            statuses = {r["status"] for r in reports.values()}
            return dict(result, status=statuses.pop() if len(statuses)==1 else "insufficient")
        db.execute("BEGIN IMMEDIATE")
        if db.execute("PRAGMA data_version").fetchone()[0] != version:
            return dict(mode="shadow", status="snapshot_changed", automatic_promotion=False)
        if past and now <= past[0]["through"]:
            return dict(mode="shadow", status="clock_reversal", automatic_promotion=False)
        save(db, project, now, winners)
    return dict(result, status="evaluated")


def save(db, project, now, winners):
    summary = json.dumps(dict(version=VERSION, hosts=winners), separators=(",",":"), allow_nan=False)
    db.execute("""CREATE TABLE IF NOT EXISTS research(
        project BLOB, seen INTEGER, summary TEXT, PRIMARY KEY(project,seen))""")
    db.execute("INSERT INTO research VALUES (?,?,?)", (project,now,summary))
    db.execute("DELETE FROM research WHERE seen<?",(now-7*DAY,))
    db.execute("""DELETE FROM research WHERE rowid IN
        (SELECT rowid FROM research ORDER BY seen DESC,rowid DESC LIMIT -1 OFFSET ?)""",(MAX_HISTORY,))
