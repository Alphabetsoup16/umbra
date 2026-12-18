"""Replay-only challengers. Each instance sees one host in one project."""
from collections import Counter, defaultdict
from math import exp


def brier(probs, actual):
    return sum((p - (label == actual)) ** 2 for label, p in probs.items())


def smooth(labels, levels, strength=4):
    """Back off to the parent distribution, always inside the current mask."""
    probs = dict.fromkeys(labels, 1 / len(labels))
    for counts in levels:
        total = sum(counts.get(a, 0) for a in probs)
        probs = {a: (counts.get(a, 0) + strength * p) / (total + strength)
                 for a, p in probs.items()}
    return probs


def share(weight, losses, rate=.05):
    """Exponentiated Brier loss with a uniform restart for regime changes."""
    left = weight * exp(-losses[0])
    right = (1 - weight) * exp(-losses[1])
    return (1 - rate) * left / (left + right) + rate / 2


def plan(probs, ranked):
    """One hypothetical read slot. Doing nothing wins ties and costs nothing."""
    if ranked not in ("inspect", "search"):
        return None
    # A wasted preparation costs twice the value of a match in this scenario.
    return ranked if probs[ranked] > 2 / 3 else None


class Replay:
    def __init__(self):
        self.counts = defaultdict(Counter)
        self.weights = defaultdict(lambda: .5)
        self.pending = {}
        self.errors = defaultdict(Counter)
        self.preparations = defaultdict(Counter)
        self.leads = defaultdict(Counter)
        self.lookahead = defaultdict(Counter)

    def resolve(self, index, key, actual):
        # Called in resolution order, strictly before the next issue timestamp.
        for level in (key[:1], (key[0], key[2]), key):
            self.counts[level][actual] += 1
        losses = self.pending.pop(index, None)
        if losses is not None:
            role = key[0]
            self.weights[role] = share(self.weights[role], losses)

    def forecasts(self, key, probs, supports):
        role = key[0]
        frozen, recent = probs["frozen"], probs["recent"]
        weight = self.weights[role]
        probs["adaptive"] = {a: weight * p + (1 - weight) * recent[a]
                             for a, p in frozen.items()}
        levels = (self.counts.get(k, {}) for k in (key[:1], (role, key[2]), key))
        probs["hierarchical"] = smooth(frozen, levels)
        # The online exact control separates pooling from simply seeing more labels.
        supports["adaptive"] = supports["hierarchical"] = supports["exact"]

    def grade(self, index, role, case, probs, picks):
        actual = case["actual"]
        errors = self.errors[role]
        errors["cases"] += 1
        losses = {name: brier(dist, actual) for name, dist in probs.items()}
        self.pending[index] = losses["frozen"], losses["recent"]
        errors.update(losses)
        if "brier" in case:
            errors["recorded"] += case["brier"]
            errors["observed"] += 1
        for name, pick in picks.items():
            if pick == actual:
                self.leads[role][name] += case["seconds"]
        if role != "request":
            # Evaluate each strategy against the same one-slot budget.
            for name in ("frozen", "exact", "hierarchical", "adaptive"):
                read = plan(probs[name], picks[name])
                bucket = self.preparations[name]
                if not read:
                    bucket["idle"] += 1
                else:
                    bucket["issued"] += 1
                    bucket["late" if case["seconds"] < 5 else
                           "matched" if read == actual else "wasted"] += 1

    def summary(self):
        return {role: {name: round(total / errors["cases"], 6)
                       for name, total in errors.items() if name not in ("cases", "observed")
                       and (name != "recorded" or errors["observed"] == errors["cases"])}
                for role, errors in self.errors.items()}
