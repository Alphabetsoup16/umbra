"""Offline retrieval replay. All keys, vectors and learned votes are transient."""

from collections import defaultdict
from hashlib import blake2b
from heapq import heappop, heappush
from math import isfinite


def fingerprint(words):
    """Normalize case and numeric literals. Keep order for directional requests."""
    terms = [w.casefold() for w in words if w.isalpha() and 2 < len(w) <= 48]
    if len(set(terms)) < 2:
        return None
    return blake2b(b"\0".join(w.encode() for w in terms), digest_size=16).digest()


def discover(order, query, vectors):
    """Challenge the weakest tail slot with the best semantic match.

    Inputs are unit vectors in stable snapshot order. Keep the first six
    positions intact and compare at an identical maximum of eight files.
    """
    base = tuple(order[:8])
    if not query:
        return base
    best, peak = None, 0.0
    tail = dict.fromkeys(base[6:], 0.0)
    for key, row in vectors.items():
        if not row:
            continue
        score = sum(x * y for x, y in zip(query, row, strict=True))
        if not isfinite(score):
            continue
        if key in tail:
            tail[key] = max(0.0, score)
        if score > peak:
            best, peak = key, score
        elif score == peak:
            best = None
    if best is None or best in base:
        return base
    if len(base) < 8:
        return base + (best,)
    weakest = min(reversed(tail), key=tail.get)
    if peak <= tail[weakest] + 0.1:
        return base
    return tuple(k for k in base if k != weakest) + (best,)


def recovery(events, start):
    """One request and revision, one tracked repair target, one matching receipt."""
    op, _, profile, result, goal, at = events[start]
    if op != "check" or not profile or result != -1:
        return None
    edited = None
    previous = at
    for action, file, kind, status, intent, when in events[start + 1 : start + 9]:
        if not previous < when <= at + 900 or intent != goal:
            return None
        previous = when
        if action == "check":
            if edited and status == 1 and kind == profile:
                return when, edited
            return None
        if action == "edit":
            if not file or kind != profile or (edited and file != edited):
                return None
            edited = file
        elif action not in ("inspect", "search"):
            return None
    return None


def replay(cases, counts, cursor=0):
    """Replay a single project revision in time order, after ranking.

    Cases carry (start, host, independent task ID, fingerprint, profile,
    shortlist, optional (completion time, edited file)). Only strictly
    earlier completed tasks vote. Do not pool conflicting precedents.
    """
    pending = []
    memory = defaultdict(dict)
    last = -1
    for serial, (at, host, task, signature, profile, order, label) in enumerate(cases):
        if at < last:
            raise ValueError("unordered replay")
        last = at
        if not task or not signature or not profile:
            continue
        while pending and pending[0][0] < at:
            _, _, key, source, file = heappop(pending)
            votes = memory[key]
            if source in votes or len(votes) < 3:
                votes[source] = file if votes.get(source, file) == file else None
            elif file not in votes.values():
                # Bounded state. A dissenting later observation vetoes reuse.
                votes[None] = None
        key = signature, profile
        votes = [f for t, f in memory.get(key, {}).items() if t != task]
        pick = votes[0] if len(votes) >= 2 and len(set(votes)) == 1 else None
        if label:
            end, target = label
            if target and at < end <= at + 900:
                heappush(pending, (end, serial, key, task, target))
            else:
                label = None
        if at <= cursor:
            continue
        c = counts[host]
        c["recovery_attempts"] += 1
        c["recovery_repeated"] += bool(votes)
        c["recovery_conflicts"] += bool(votes) and (
            None in votes or len(set(votes)) > 1
        )
        c["recovery_offers"] += bool(pick)
        if not label:
            continue
        c["recovery_verified"] += 1
        before = target in order[:8]
        after = (
            before if not pick or pick in order[:8] else target in (*order[:7], pick)
        )
        c["recovery_base"] += before
        c["recovery_gained"] += after and not before
        c["recovery_lost"] += before and not after
        c["recovery_scored"] += bool(pick)
        c["recovery_correct"] += pick == target
