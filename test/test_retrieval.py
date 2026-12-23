"""Synthetic inputs only. The reference and local study share this contract."""

import sys
import unittest
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "test"))
from reference import retrieval as r


def case(at, source, file="fix", end=None, profile=3, signature=b"task"):
    label = (end or at + 2, file) if file else None
    return at, "client", source, signature, profile, tuple("abcdefgh"), label


def run_cases(*cases, cursor=0):
    counts = defaultdict(Counter)
    r.replay(cases, counts, cursor)
    return counts["client"]


class Retrieval(unittest.TestCase):
    def test_replay_does_not_replace_runtime_retrieval(self):
        from unittest.mock import patch
        with patch.object(sys, "path", [str(ROOT / "resources"), *sys.path]):
            import retrieval
            self.assertIsNot(r, retrieval)
            self.assertTrue(callable(retrieval.focus))
            self.assertTrue(callable(r.replay))

    def test_semantic_only_and_tail(self):
        order = tuple("abcdefghijk")
        query = (1.0, 0.0)
        vectors = {"g": (0.2, 0.98), "h": (0.7, 0.71), "novel": query}
        self.assertEqual(r.discover(order, query, vectors), (*"abcdefh", "novel"))
        self.assertEqual(r.discover((), query, vectors), ("novel",))
        self.assertEqual(r.discover(order, (), vectors), order[:8])
        for data in (
            {},
            {"other": query, **vectors},
            {"g": query},
            {"new": (-1.0, 0.0)},
            {"new": (float("nan"), 0.0)},
            {"new": (0.05, 0.99)},
        ):
            self.assertEqual(r.discover(order, query, data), order[:8])
        with self.assertRaises(ValueError):
            r.discover(order, query, {"x": (1.0,)})

    def test_fingerprint_preserves_direction(self):
        key = r.fingerprint(["Parse", "orders", "123"])
        self.assertTrue(key)
        self.assertEqual(key, r.fingerprint(["parse", "orders", "456"]))
        self.assertNotEqual(key, r.fingerprint(["orders", "parse"]))
        self.assertIsNone(r.fingerprint(["123", "parse"]))

    def test_receipts_require_one_tracked_target(self):
        failed = ("check", None, 3, -1, "fix", 10)
        edit = ("edit", "target", 3, 0, "fix", 11)
        passed = ("check", None, 3, 1, "fix", 15)
        self.assertEqual(r.recovery([failed, edit, passed], 0), (15, "target"))
        for middle in (
            [],
            [edit, edit],
            [edit, ("edit", "other", 3, 0, "fix", 12)],
            [("edit", "target", 0, 0, "fix", 11)],
            [("attempt", None, 3, 0, "fix", 11), edit],
        ):
            self.assertIsNone(r.recovery([failed, *middle, passed], 0))
        for end in (
            failed,
            ("check", None, 2, 1, "fix", 12),
            ("check", None, 3, 0, "fix", 12),
            ("check", None, 3, 1, "new", 12),
            ("check", None, 3, 1, "fix", 911),
        ):
            self.assertIsNone(r.recovery([failed, edit, end], 0))

    def test_learning_uses_only_strictly_prior_independent_sources(self):
        a, b = case(1, "a"), case(4, "b")
        for c in (
            case(6, "c"),
            case(7, "a"),
            case(7, "c", profile=1),
            case(7, "c", signature=b"other"),
        ):
            self.assertEqual(run_cases(a, b, c)["recovery_offers"], 0)
        counts = run_cases(a, b, case(7, "c"), cursor=5)
        self.assertEqual(
            (counts["recovery_verified"], counts["recovery_gained"]), (1, 1)
        )
        self.assertEqual(run_cases(a, b, case(7, "c", "h"))["recovery_lost"], 1)
        self.assertEqual(run_cases(a, b, case(7, "c", None))["recovery_scored"], 0)
        self.assertEqual(run_cases(a, case(4, "a"), case(8, "c"))["recovery_offers"], 0)
        with self.assertRaises(ValueError):
            run_cases(b, a)

    def test_late_and_conflicting_outcomes(self):
        prefix = [case(1, "a", end=10), case(3, "b"), case(7, "c", "other")]
        self.assertEqual(run_cases(*prefix, case(11, "d"))["recovery_offers"], 0)
        prefix = [case(i * 5, str(i)) for i in range(1, 4)]
        self.assertEqual(
            run_cases(*prefix, case(20, "d", "other"), case(25, "e"), cursor=22)[
                "recovery_offers"
            ],
            0,
        )


class Invariants(unittest.TestCase):
    def test_randomized_candidate_budget_and_stability(self):
        from random import Random

        rng = Random(16)
        for n in range(48):
            order = list(range(n))
            rng.shuffle(order)
            vectors = {i: (rng.uniform(-1, 1),) for i in range(n + 10)}
            before = tuple(order[:8])
            after = r.discover(order, (1.0,), vectors)
            self.assertEqual(after[: min(6, n)], before[:6])
            self.assertLessEqual(len(after), 8)
            self.assertEqual(len(after), len(set(after)))
            self.assertLessEqual(len(set(after) - set(before)), 1)
            self.assertEqual(
                after, r.discover(order, (1.0,), dict(reversed(vectors.items())))
            )

    def test_late_label_never_changes_earlier_offers(self):
        for delay in (6, 7, 90, 900):
            for outcome in ("fix", "different", None):
                c = run_cases(case(1, "a", outcome, delay), case(2, "b"), case(6, "c"))
                self.assertEqual(c["recovery_offers"], 0)


if __name__ == "__main__":
    unittest.main()
